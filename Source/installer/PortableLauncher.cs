// Single-file Windows distribution. Only the published application is cached.
// Wallet data is addressed relative to the outer executable, even after an update.
using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using System.Windows.Forms;

internal static class PortableLauncher
{
    private static readonly Assembly Self = Assembly.GetExecutingAssembly();

    private const int MoveReplaceExisting = 0x1;
    private const int MoveWriteThrough = 0x8;

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true, ExactSpelling = true)]
    private static extern bool MoveFileExW(string source, string destination, int flags);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern bool CreateHardLinkW(string link, string existing, IntPtr reserved);

    private static void RejectLink(string path)
    {
        if ((File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0)
            throw new IOException("A link was found inside the application cache.");
    }

    private static string DirectoryUnder(string parent, string name)
    {
        string path = Path.Combine(parent, name);
        Directory.CreateDirectory(path);
        RejectLink(path);
        return path;
    }

    private static FileStream LockCache(string path)
    {
        Stopwatch timer = Stopwatch.StartNew();
        while (true)
        {
            try
            {
                if (File.Exists(path)) RejectLink(path);
                return new FileStream(path, FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None);
            }
            catch (IOException error)
            {
                int code = error.HResult & 65535;
                if ((code != 32 && code != 33) || timer.Elapsed.TotalSeconds >= 90) throw;
                Thread.Sleep(80);
            }
        }
    }

    private static bool Matches(string path, string digest, long size)
    {
        if (!File.Exists(path)) return false;
        RejectLink(path);
        using (var input = File.OpenRead(path))
        using (var hash = SHA256.Create())
        {
            if (input.Length != size) return false;
            string actual = BitConverter.ToString(hash.ComputeHash(input)).Replace("-", "");
            return String.Equals(actual, digest, StringComparison.OrdinalIgnoreCase);
        }
    }

    private static void Restore(ZipArchiveEntry entry, string target, string digest, long size)
    {
        if (entry == null || entry.Length != size) throw new InvalidDataException("Incomplete package.");
        string partial = target + ".partial";
        if (File.Exists(partial))
        {
            RejectLink(partial);
            File.Delete(partial);
        }
        using (var input = entry.Open())
        using (var output = new FileStream(partial, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            input.CopyTo(output);
        if (!Matches(partial, digest, size)) throw new InvalidDataException("Application file verification failed.");
        // An interrupted repair can leave a missing target. The next run repeats this step.
        if (File.Exists(target)) File.Delete(target);
        File.Move(partial, target);
    }

    private const string LayoutMarker = "grinsight-data.marker";
    private static readonly byte[] LayoutIdentity = Encoding.ASCII.GetBytes("GRINSIGHT-LAYOUT-1\n");

    private static bool OwnedDataRoot(string path)
    {
        try
        {
            RejectLink(path);
            string marker = Path.Combine(path, LayoutMarker);
            RejectLink(marker);
            using (var input = File.OpenRead(marker))
            {
                if (input.Length != LayoutIdentity.Length) return false;
                foreach (byte expected in LayoutIdentity)
                    if (input.ReadByte() != expected) return false;
                return true;
            }
        }
        catch (IOException) { return false; }
        catch (UnauthorizedAccessException) { return false; }
    }

    private static string CacheRoot(string local)
    {
        string preferred = Path.Combine(local, "GrinSight");
        if (!Directory.Exists(preferred) && !File.Exists(preferred))
        {
            // Publish a complete ownership marker without ever entering an
            // already existing directory that could belong to another app.
            string staging = Path.Combine(local, ".grinsight-layout-" + Guid.NewGuid().ToString("N"));
            try
            {
                Directory.CreateDirectory(staging);
                using (var marker = new FileStream(Path.Combine(staging, LayoutMarker),
                    FileMode.CreateNew, FileAccess.Write, FileShare.None, 4096, FileOptions.WriteThrough))
                {
                    marker.Write(LayoutIdentity, 0, LayoutIdentity.Length);
                    marker.Flush(true);
                }
                Directory.Move(staging, preferred);
            }
            catch (IOException)
            {
                // Another launcher may have claimed the same name.
            }
            finally
            {
                if (Directory.Exists(staging))
                {
                    File.Delete(Path.Combine(staging, LayoutMarker));
                    Directory.Delete(staging);
                }
            }
        }
        return OwnedDataRoot(preferred) ? preferred : DirectoryUnder(local, "GrinSightLight");
    }

    private static string Prepare(out bool bundledOnion)
    {
        bundledOnion = false;
        string local = Environment.GetEnvironmentVariable("LOCALAPPDATA");
        if (String.IsNullOrEmpty(local)) local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        if (String.IsNullOrEmpty(local) || !Path.IsPathRooted(local))
            throw new IOException("A local application data directory is required.");
        string cache = DirectoryUnder(CacheRoot(local), "portable-runtime");
        using (var manifest = new StreamReader(Self.GetManifestResourceStream("runtime.catalog"), Encoding.UTF8))
        {
            string runtime = DirectoryUnder(cache, manifest.ReadLine());
            using (LockCache(Path.Combine(runtime, "prepare.lock")))
            using (var payload = Self.GetManifestResourceStream("runtime.zip"))
            using (var zip = new ZipArchive(payload, ZipArchiveMode.Read))
            {
                DirectoryUnder(runtime, "bin");
                string line;
                while ((line = manifest.ReadLine()) != null)
                {
                    string[] fields = line.Split('\t');
                    if (fields[0] == @"bin\grinsight-onion.exe") bundledOnion = true;
                    // The build generates paths only from its fixed package allowlist.
                    string target = Path.Combine(runtime, fields[0]);
                    long length = Int64.Parse(fields[2], System.Globalization.CultureInfo.InvariantCulture);
                    if (!Matches(target, fields[1], length))
                        Restore(zip.GetEntry(fields[3]), target, fields[1], length);
                }
            }
            return runtime;
        }
    }

    // Windows argv escaping, including trailing backslashes inside quotes.
    private static string Quote(string value)
    {
        var quoted = new StringBuilder("\"");
        int slashes = 0;
        foreach (char ch in value)
        {
            if (ch == '\\') { slashes++; continue; }
            quoted.Append('\\', ch == '"' ? 2 * slashes + 1 : slashes);
            quoted.Append(ch);
            slashes = 0;
        }
        return quoted.Append('\\', 2 * slashes).Append('"').ToString();
    }

    private static string[] WindowArgs(string[] args, string runtime, bool bundledOnion)
    {
        var result = new List<string>(args);
        if (result.Contains("--snapshot") || result.Contains("--host")) return args;
        string bin = Path.Combine(runtime, "bin");
        result.AddRange(new[] { "--host", Path.Combine(bin, "grinsight-host.exe") });
        if (!result.Contains("--profile"))
            result.AddRange(new[] { "--profile", Path.Combine(Path.GetDirectoryName(Self.Location), "data", "profile") });
        if (!result.Contains("--scenario"))
        {
            if (!result.Contains("--chain"))
                result.AddRange(new[] { "--chain", Path.Combine(bin, "grinsight-chain.exe") });
            if (bundledOnion && !result.Contains("--onion"))
                result.AddRange(new[] { "--onion", Path.Combine(bin, "grinsight-onion.exe") });
            if (!result.Contains("--transport"))
                result.AddRange(new[] { "--transport", Path.Combine(bin, "grinsight-mailbox.exe") });
            if (!result.Contains("--relay"))
                result.AddRange(new[] { "--relay", "wss://relay.floonet.dev" });
        }
        return result.ToArray();
    }

    private static FileStream OpenUpdateLock(string program)
    {
        string guard = program + ".update-lock";
        if (!File.Exists(guard)) return null;
        RejectLink(guard);
        return new FileStream(guard, FileMode.Open, FileAccess.ReadWrite, FileShare.None);
    }

    // Read the receipt and backup while the caller holds the update lock.
    private static bool PendingUpdate(string program)
    {
        var version = Attribute.GetCustomAttribute(Self, typeof(AssemblyInformationalVersionAttribute))
            as AssemblyInformationalVersionAttribute;
        string receipt = program + ".update-receipt";
        string backup = program + ".old";
        if (version == null || !File.Exists(receipt) || !File.Exists(backup)) return false;
        RejectLink(program);
        RejectLink(receipt);
        RejectLink(backup);
        return new FileInfo(receipt).Length <= 64 &&
            String.Equals(File.ReadAllText(receipt), version.InformationalVersion, StringComparison.Ordinal);
    }

    private static bool HasPendingUpdate()
    {
        string program = Self.Location;
        try
        {
            using (var guard = OpenUpdateLock(program))
                return guard != null && PendingUpdate(program);
        }
        catch (IOException) { return false; }
        catch (UnauthorizedAccessException) { return false; }
    }

    private static bool RestoreUpdate(string[] args, out string failure)
    {
        failure = null;
        try
        {
            string program = Self.Location;
            string backup = program + ".old";
            string receipt = program + ".update-receipt";
            using (var guard = OpenUpdateLock(program))
            {
                if (guard == null || !PendingUpdate(program)) return false;

                string failed = program + ".failed-" + Guid.NewGuid().ToString("N");
                bool savedFailure = CreateHardLinkW(failed, program, IntPtr.Zero);
                if (!MoveFileExW(backup, program, MoveReplaceExisting | MoveWriteThrough))
                {
                    var moveFailure = new Win32Exception(Marshal.GetLastWin32Error());
                    if (savedFailure) File.Delete(failed);
                    throw moveFailure;
                }
                File.Delete(receipt);
            }
            var start = new ProcessStartInfo(program, "--update-failed " +
                String.Join(" ", Array.ConvertAll(args, Quote)));
            start.UseShellExecute = false;
            start.WorkingDirectory = Path.GetDirectoryName(program);
            using (var previous = Process.Start(start))
                if (previous == null) throw new IOException("The previous GrinSight version could not be started.");
            return true;
        }
        catch (Exception error)
        {
            failure = error.Message;
            return false;
        }
    }

    [STAThread]
    private static int Main(string[] args)
    {
        bool restarting = args.Length >= 2 && args[0] == "--resume-update-after";
        bool predecessorFinished = false;
        bool recoverOnFailure = args.Length == 0; // The user may be reopening after an interrupted handoff.
        try
        {
            if (restarting)
            {
                int predecessor;
                if (!Int32.TryParse(args[1], out predecessor) || predecessor <= 0)
                    throw new IOException("The previous GrinSight process was not identified.");
                try
                {
                    using (var process = Process.GetProcessById(predecessor))
                        if (!process.WaitForExit(30000))
                            throw new IOException("The previous GrinSight process did not exit.");
                }
                catch (ArgumentException) { } // the old process has already exited
                var forwarded = new string[args.Length - 2];
                Array.Copy(args, 2, forwarded, 0, forwarded.Length);
                args = forwarded;
                predecessorFinished = true;
                recoverOnFailure = true;
            }
            bool bundledOnion;
            string runtime;
            try
            {
                runtime = Prepare(out bundledOnion);
            }
            catch (PathTooLongException)
            {
                throw new IOException("The portable cache path under LOCALAPPDATA is too long. Start GrinSight again with a shorter private local application data path for this process.");
            }
            if (args.Length == 1 && args[0] == "--prepare-only")
            {
                byte[] prepared = Encoding.UTF8.GetBytes("PORTABLE_RUNTIME=" + runtime + Environment.NewLine);
                using (var output = Console.OpenStandardOutput())
                    output.Write(prepared, 0, prepared.Length);
                return 0;
            }
            if (args.Length > 0 && (args[0] == "--verify-checkpoint" || args[0] == "--verify-update"))
            {
                string command;
                if (args[0] == "--verify-checkpoint")
                {
                    if (args.Length != 3) { Console.Error.WriteLine("Usage: --verify-checkpoint main|test FILE_OR_DIRECTORY"); return 2; }
                    command = "verify-checkpoint " + Quote(args[1]) + " " + Quote(Path.GetFullPath(args[2]));
                }
                else
                {
                    var forwarded = new string[args.Length - 1];
                    Array.Copy(args, 1, forwarded, 0, forwarded.Length);
                    command = "verify-update " + String.Join(" ", Array.ConvertAll(forwarded, Quote));
                }
                var verify = new ProcessStartInfo(Path.Combine(runtime, @"bin\grinsight-chain.exe"), command);
                verify.UseShellExecute = false;
                verify.CreateNoWindow = true;
                verify.RedirectStandardOutput = true;
                verify.RedirectStandardError = true;
                using (var process = Process.Start(verify))
                {
                    // A verifier can fill either pipe before it writes or closes the other.
                    // Stream the bytes without waiting for a line or buffering a whole diagnostic.
                    var stdout = process.StandardOutput.BaseStream.CopyToAsync(Console.OpenStandardOutput());
                    var stderr = process.StandardError.BaseStream.CopyToAsync(Console.OpenStandardError());
                    System.Threading.Tasks.Task.WaitAll(stdout, stderr);
                    process.WaitForExit();
                    return process.ExitCode;
                }
            }
            bool checkingUpdate = predecessorFinished || (recoverOnFailure && HasPendingUpdate());
            string uiArgs = String.Join(" ", Array.ConvertAll(WindowArgs(args, runtime, bundledOnion), Quote));
            var start = new ProcessStartInfo(Path.Combine(runtime, "GrinSight.exe"),
                checkingUpdate ? "--update-start " + uiArgs : uiArgs);
            start.UseShellExecute = false;
            start.WorkingDirectory = restarting || args.Length == 0 ? runtime : Environment.CurrentDirectory;
            start.EnvironmentVariables["GRINSIGHT_PORTABLE_EXE"] = Self.Location;
            using (var launcher = Process.GetCurrentProcess())
                start.EnvironmentVariables["GRINSIGHT_PORTABLE_PID"] =
                    launcher.Id.ToString(System.Globalization.CultureInfo.InvariantCulture);
            using (var window = Process.Start(start))
            {
                window.WaitForExit();
                if (recoverOnFailure && window.ExitCode != 0)
                {
                    string recoveryError;
                    RestoreUpdate(args, out recoveryError);
                    if (recoveryError != null)
                        MessageBox.Show(recoveryError, "GrinSight", MessageBoxButtons.OK, MessageBoxIcon.Error);
                }
                return window.ExitCode;
            }
        }
        catch (Exception error)
        {
            string recoveryError = null;
            if (recoverOnFailure && RestoreUpdate(args, out recoveryError)) return 1;
            string message = "GrinSight could not prepare or start the portable application. " + error.Message;
            if (recoveryError != null) message += Environment.NewLine + recoveryError;
            if (restarting || args.Length == 0)
                MessageBox.Show(message, "GrinSight", MessageBoxButtons.OK, MessageBoxIcon.Error);
            else Console.Error.WriteLine(message);
            return 1;
        }
    }
}
