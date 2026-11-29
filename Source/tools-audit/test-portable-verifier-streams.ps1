# Run the production single-file launcher with a synthetic verifier and an empty cache.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression,System.IO.Compression.FileSystem
$csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$launcher = Join-Path $PSScriptRoot '..\installer\PortableLauncher.cs'
$base = (Get-Item -LiteralPath ([IO.Path]::GetTempPath())).FullName.TrimEnd('\')
$name = 'GrinSightPortablePipes-' + [Guid]::NewGuid().ToString('N')
$work = (New-Item -Type Directory -Path (Join-Path $base $name)).FullName
try {
    $fixture = Join-Path $work 'Verifier.cs'
    $hostExe = Join-Path $work 'grinsight-chain.exe'
    [IO.File]::WriteAllText($fixture, @'
using System;
using System.IO;
internal static class Verifier {
    static int Main(string[] args) {
        if (args.Length != 3 || args[0] != "verify-checkpoint" || args[1] != "test") return 23;
        byte[] block = new byte[64 * 1024];
        using (var log = Console.OpenStandardError())
        using (var output = Console.OpenStandardOutput()) {
            for (int n = 0; n < 32; n++) log.Write(block, 0, block.Length);
            for (int n = 0; n < 17; n++) output.Write(block, 0, block.Length);
            log.WriteByte(69); output.WriteByte(79);
        }
        return 17;
    }
}
'@)
    & $csc /nologo /target:exe "/out:$hostExe" $fixture
    if ($LASTEXITCODE) { throw 'Verifier fixture did not compile' }
    $zipPath = Join-Path $work 'runtime.zip'
    $zip = [IO.Compression.ZipFile]::Open($zipPath, [IO.Compression.ZipArchiveMode]::Create)
    try { [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, $hostExe, 'bin/grinsight-chain.exe') }
    finally { $zip.Dispose() }
    $catalog = Join-Path $work 'runtime.catalog'
    $digest = (Get-FileHash -LiteralPath $hostExe -Algorithm SHA256).Hash
    $row = @('bin\grinsight-chain.exe', $digest, (Get-Item -LiteralPath $hostExe).Length, 'bin/grinsight-chain.exe') -join [char]9
    [IO.File]::WriteAllLines($catalog, [string[]]@('isolated-test', $row))
    $exe = Join-Path $work 'GrinSight.exe'
    & $csc /nologo /target:winexe /platform:x64 /reference:System.IO.Compression.dll /reference:System.Windows.Forms.dll "/resource:$zipPath,runtime.zip" "/resource:$catalog,runtime.catalog" "/out:$exe" $launcher
    if ($LASTEXITCODE) { throw 'Production portable launcher did not compile' }

    $info = New-Object Diagnostics.ProcessStartInfo
    $info.FileName = $exe
    $info.WorkingDirectory = $work
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = [Text.Encoding]::UTF8

    function Prepare-Fixture([string]$localPath) {
        $info.Arguments = '--prepare-only'
        $info.EnvironmentVariables['LOCALAPPDATA'] = $localPath
        $p = [Diagnostics.Process]::Start($info)
        try {
            $out = $p.StandardOutput.ReadToEndAsync()
            $err = $p.StandardError.ReadToEndAsync()
            if (!$p.WaitForExit(15000)) { $p.Kill(); throw 'Portable preparation stalled' }
            [PSCustomObject]@{
                Code = $p.ExitCode
                Output = $out.GetAwaiter().GetResult().Trim()
                Error = $err.GetAwaiter().GetResult().Trim()
            }
        } finally { $p.Dispose() }
    }

    $local = Join-Path $work ('local-' + [char]0x6708)
    $prepared = Prepare-Fixture $local
    $runtime = Join-Path $local 'GrinSight\portable-runtime\isolated-test'
    if ($prepared.Code -ne 0 -or $prepared.Output -cne "PORTABLE_RUNTIME=$runtime" -or ![IO.Directory]::Exists($runtime)) {
        throw "The launcher did not prepare and report the synthetic runtime: $($prepared.Error)"
    }
    Write-Output 'PASS portable --prepare-only reports its Unicode cache path'

    $deepLocal = Join-Path $work ('d' * [Math]::Max(40, 251 - $work.Length))
    $deep = Prepare-Fixture $deepLocal
    if ($deep.Code -eq 0) {
        if ($deep.Output -notlike 'PORTABLE_RUNTIME=*') { throw 'No path reported for a supported deep cache' }
        Write-Output 'PASS deep cache preparation uses Windows long-path support'
    } elseif ($deep.Code -eq 1 -and $deep.Error.Contains('portable cache path under LOCALAPPDATA is too long')) {
        Write-Output 'PASS portable reports how to recover from an unsupported deep cache path'
    } else {
        throw "Unexpected deep-cache response: $($deep.Error)"
    }

    $info.Arguments = '--verify-checkpoint test "sample file"'
    $info.EnvironmentVariables['LOCALAPPDATA'] = $local
    $process = [Diagnostics.Process]::Start($info)
    $stdout = New-Object IO.MemoryStream
    $stderr = New-Object IO.MemoryStream
    try {
        $outTask = $process.StandardOutput.BaseStream.CopyToAsync($stdout)
        $errTask = $process.StandardError.BaseStream.CopyToAsync($stderr)
        if (!$process.WaitForExit(15000)) { $process.Kill(); throw 'Verifier output pipes stalled' }
        [Threading.Tasks.Task]::WaitAll($outTask, $errTask)
        if ($process.ExitCode -ne 17) { throw "Verifier exit code changed: $($process.ExitCode)" }
        function Check-Output([IO.MemoryStream]$stream, [int]$blocks, [byte]$end) {
            $expected = New-Object byte[] (65536 * $blocks + 1)
            $expected[$expected.Length - 1] = $end
            $sha = [Security.Cryptography.SHA256]::Create()
            try {
                $stream.Position = 0
                if ([Convert]::ToBase64String($sha.ComputeHash($stream)) -ne [Convert]::ToBase64String($sha.ComputeHash($expected))) { throw 'Verifier output bytes changed' }
            } finally { $sha.Dispose() }
        }
        Check-Output $stdout 17 79
        Check-Output $stderr 32 69
        Write-Output "PASS portable --verify-checkpoint streams, stdout=$($stdout.Length), stderr=$($stderr.Length), exit=17"
    } finally { $stdout.Dispose(); $stderr.Dispose(); $process.Dispose() }
} finally {
    $dir = Get-Item -LiteralPath $work
    if ($dir.Name -ne $name -or $dir.Parent.FullName.TrimEnd('\') -ne $base -or ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Unexpected temporary directory' }
    if (Get-ChildItem -LiteralPath $dir.FullName -Recurse -Force -Attributes ReparsePoint) { throw 'Refusing to remove a linked test directory' }
    Remove-Item -LiteralPath $dir.FullName -Recurse -Force
}
