// Single-file Windows distribution. Only the published application is cached.
// Wallet data is addressed relative to the outer executable, even after an update.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Security.Cryptography;
using System.Text;
using System.Threading;
using System.Windows.Forms;

internal static class PortableLauncher
{
    private static readonly Assembly Self = Assembly.GetExecutingAssembly();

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

    // Keep logs and other service files. Never follow a link while checking
    // for uncatalogued libraries, including nested copies.
    private static void CheckCacheFiles(string directory, HashSet<string> libraries)
    {
        foreach (string path in Directory.EnumerateFileSystemEntries(directory))
        {
            RejectLink(path);
            if (Directory.Exists(path))
                CheckCacheFiles(path, libraries);
            else if (String.Equals(Path.GetExtension(path), ".dll", StringComparison.OrdinalIgnoreCase)
                && !libraries.Contains(path))
                throw new IOException("Unexpected DLL in the application cache.");
        }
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
                var libraries = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
                string line;
                while ((line = manifest.ReadLine()) != null)
                {
                    string[] fields = line.Split('\t');
                    if (fields[0] == @"bin\grinsight-onion.exe") bundledOnion = true;
                    // The build generates paths only from its fixed package allowlist.
                    string target = Path.Combine(runtime, fields[0]);
                    if (String.Equals(Path.GetExtension(target), ".dll", StringComparison.OrdinalIgnoreCase))
                        libraries.Add(target);
                    long length = Int64.Parse(fields[2], System.Globalization.CultureInfo.InvariantCulture);
                    if (!Matches(target, fields[1], length))
                        Restore(zip.GetEntry(fields[3]), target, fields[1], length);
                }
                CheckCacheFiles(runtime, libraries);
            }
            return runtime;
        }
    }

    // Every version unpacks into a folder of its own, named by its digest.
    // The ones of other versions are only copies of what their launcher holds.
    private static void ForgetOtherVersions(string runtime)
    {
        try
        {
            string cache = Path.GetDirectoryName(runtime);
            foreach (string found in Directory.GetDirectories(cache))
            {
                string name = Path.GetFileName(found);
                if (String.Equals(found, runtime, StringComparison.OrdinalIgnoreCase)
                    || !System.Text.RegularExpressions.Regex.IsMatch(name, @"\A[0-9a-f]{64}(\.old)?\z")) continue;
                try
                {
                    RejectLink(found);
                    string old = name.EndsWith(".old", StringComparison.Ordinal) ? found : found + ".old";
                    // Windows does not open the file of a running program for writing.
                    foreach (string part in Directory.GetFiles(found, "*", SearchOption.AllDirectories))
                        using (new FileStream(part, FileMode.Open, FileAccess.ReadWrite, FileShare.None)) { }
                    if (old != found) Directory.Move(found, old);
                    Directory.Delete(old, true);
                }
                catch (IOException) { } // in use, or tried again at the next start
                catch (UnauthorizedAccessException) { }
            }
        }
        catch (IOException) { }
        catch (UnauthorizedAccessException) { }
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
        if (result.Contains("--host") || (args.Length == 1 && args[0] == "--check-install")) return args;
        string bin = Path.Combine(runtime, "bin");
        result.AddRange(new[] { "--host", Path.Combine(bin, "grinsight-host.exe") });
        if (!result.Contains("--profile") && !result.Contains("--wallet-root"))
            result.AddRange(new[] { "--wallet-root", Path.Combine(Path.GetDirectoryName(Self.Location), "data", "profile") });
        if (!result.Contains("--chain"))
            result.AddRange(new[] { "--chain", Path.Combine(bin, "grinsight-chain.exe") });
        if (bundledOnion && !result.Contains("--onion"))
            result.AddRange(new[] { "--onion", Path.Combine(bin, "grinsight-onion.exe") });
        if (!result.Contains("--transport"))
            result.AddRange(new[] { "--transport", Path.Combine(bin, "grinsight-mailbox.exe") });
        if (!result.Contains("--relay"))
            result.AddRange(new[] { "--relay", "wss://relay.floonet.dev" });
        return result.ToArray();
    }

    [STAThread]
    private static int Main(string[] args)
    {
        try
        {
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
            string uiArgs = String.Join(" ", Array.ConvertAll(WindowArgs(args, runtime, bundledOnion), Quote));
            var start = new ProcessStartInfo(Path.Combine(runtime, "GrinSight.exe"),
                uiArgs);
            start.UseShellExecute = false;
            start.WorkingDirectory = args.Length == 0 ? runtime : Environment.CurrentDirectory;
            start.EnvironmentVariables["GRINSIGHT_PORTABLE_EXE"] = Self.Location;
            using (var launcher = Process.GetCurrentProcess())
                start.EnvironmentVariables["GRINSIGHT_PORTABLE_PID"] =
                    launcher.Id.ToString(System.Globalization.CultureInfo.InvariantCulture);
            using (var window = Process.Start(start))
            {
                ForgetOtherVersions(runtime);
                window.WaitForExit();
                return window.ExitCode;
            }
        }
        catch (Exception error)
        {
            string message = "GrinSight could not prepare or start the portable application. " + error.Message;
            if (args.Length == 0)
                MessageBox.Show(message, "GrinSight", MessageBoxButtons.OK, MessageBoxIcon.Error);
            else Console.Error.WriteLine(message);
            return 1;
        }
    }
}
