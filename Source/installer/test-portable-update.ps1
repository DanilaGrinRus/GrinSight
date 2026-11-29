param(
    [string]$LauncherSource = (Join-Path $PSScriptRoot 'PortableLauncher.cs'),
    [string]$Scratch = [IO.Path]::GetTempPath()
)

$ErrorActionPreference = 'Stop'
$launcher = (Resolve-Path -LiteralPath $LauncherSource).Path
$root = Join-Path $Scratch ('gs-portable-recovery-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $root | Out-Null
$csc = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'

function Compile([string]$output, [string[]]$sources, [string[]]$options = @()) {
    & $csc /nologo /target:winexe /platform:x64 "/out:$output" @options @sources
    if ($LASTEXITCODE -ne 0) { throw "Could not compile $output" }
}

$oldStub = Join-Path $root 'Old.cs'
Set-Content -LiteralPath $oldStub -Encoding ascii -Value @'
using System;
using System.IO;
class Old {
    static void Main(string[] args) {
        string marker = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "restored.args");
        File.WriteAllLines(marker + ".pending", args);
        File.Move(marker + ".pending", marker);
    }
}
'@
$old = Join-Path $root 'old.exe'
Compile $old @($oldStub)
$oldHash = (Get-FileHash -LiteralPath $old).Hash

$nextStub = Join-Path $root 'Next.cs'
Set-Content -LiteralPath $nextStub -Encoding ascii -Value @'
using System;
class Next {
    static int Main(string[] args) {
        // A host startup error is fatal to the inner window only on an update.
        return Array.IndexOf(args, "--update-start") >= 0 ? 9 : 0;
    }
}
'@
$window = Join-Path $root 'GrinSight.exe'
Compile $window @($nextStub)
$catalog = Join-Path $root 'catalog.txt'
$zip = Join-Path $root 'runtime.zip'
$digest = (Get-FileHash -LiteralPath $window).Hash
$length = (Get-Item -LiteralPath $window).Length
Set-Content -LiteralPath $catalog -Encoding ascii -Value @(
    'test-runtime', (@('GrinSight.exe', $digest, $length, 'GrinSight.exe') -join [char]9)
)
Compress-Archive -LiteralPath $window -DestinationPath $zip

$info = Join-Path $root 'AssemblyInfo.cs'
Set-Content -LiteralPath $info -Encoding ascii -Value '[assembly:System.Reflection.AssemblyInformationalVersion("0.4.9")]'
$common = @('/reference:System.IO.Compression.dll', '/reference:System.Windows.Forms.dll')
$runtime = @("/resource:$catalog,runtime.catalog", "/resource:$zip,runtime.zip")
$scenarios = @(
    @{Name = 'prepare'; Options = @(); ExitCode = 1},
    @{Name = 'window'; Options = $runtime; ExitCode = 9},
    @{Name = 'manual-prepare'; Options = @(); ExitCode = 1; NoResume = $true},
    @{Name = 'manual-window'; Options = $runtime; ExitCode = 9; NoResume = $true},
    @{Name = 'stale-receipt'; Options = $runtime; ExitCode = 0; NoResume = $true; Stale = $true}
)
$savedLocal = $env:LOCALAPPDATA
$savedRoaming = $env:APPDATA
try {
    foreach ($case in $scenarios) {
        $dir = Join-Path $root $case.Name
        $env:LOCALAPPDATA = Join-Path $dir 'local'
        $env:APPDATA = Join-Path $dir 'roaming'
        New-Item -ItemType Directory -Path $env:LOCALAPPDATA, $env:APPDATA -Force | Out-Null
        $program = Join-Path $dir 'GrinSight.exe'
        $profile = Join-Path $dir 'test profile'
        Compile $program @($launcher, $info) ($common + $case.Options)
        $nextHash = (Get-FileHash -LiteralPath $program).Hash
        Copy-Item -LiteralPath $old -Destination "$program.old"
        $receiptVersion = if ($case.Stale) { '0.4.8' } else { '0.4.9' }
        [IO.File]::WriteAllText("$program.update-receipt", $receiptVersion)
        [IO.File]::WriteAllText("$program.update-lock", '')

        $start = @{FilePath = $program; WindowStyle = 'Hidden'; PassThru = $true}
        $expected = @('--update-failed')
        if (!$case.NoResume) {
            $start.ArgumentList = @('--resume-update-after', '2147483647', '--profile', ('"' + $profile + '"'))
            $expected += @('--profile', $profile)
        }
        $child = Start-Process @start
        try {
            if (!$child.WaitForExit(15000)) {
                $child.Kill()
                throw "$($case.Name) fixture did not finish"
            }
            if ($child.ExitCode -ne $case.ExitCode) { throw "$($case.Name) returned $($child.ExitCode)" }
        } finally {
            $child.Dispose()
        }
        $started = Join-Path $dir 'restored.args'
        if ($case.Stale) {
            if ((Get-FileHash -LiteralPath $program).Hash -ne $nextHash -or
                !(Test-Path -LiteralPath "$program.old") -or
                [IO.File]::ReadAllText("$program.update-receipt") -ne $receiptVersion -or
                (Test-Path -LiteralPath $started)) {
                throw 'A receipt for another version started recovery'
            }
            'Passed ordinary startup with a stale receipt'
            continue
        }
        $timer = [Diagnostics.Stopwatch]::StartNew()
        while (!(Test-Path -LiteralPath $started) -and $timer.Elapsed.TotalSeconds -lt 5) {
            Start-Sleep -Milliseconds 50
        }
        $argsSeen = @(Get-Content -LiteralPath $started)
        if (($argsSeen -join [char]10) -cne ($expected -join [char]10)) {
            throw 'The previous application did not receive the expected restart arguments'
        }
        if ((Get-FileHash -LiteralPath $program).Hash -ne $oldHash -or
            (Test-Path -LiteralPath "$program.old") -or (Test-Path -LiteralPath "$program.update-receipt")) {
            throw 'The previous executable was not restored'
        }
        $failed = @(Get-ChildItem -LiteralPath $dir -File -Filter 'GrinSight.exe.failed-*')
        if ($failed.Count -ne 1 -or (Get-FileHash -LiteralPath $failed[0].FullName).Hash -ne $nextHash) {
            throw 'The failed executable was not preserved'
        }
        "Passed $($case.Name) failure recovery"
    }
} finally {
    $env:LOCALAPPDATA = $savedLocal
    $env:APPDATA = $savedRoaming
}
