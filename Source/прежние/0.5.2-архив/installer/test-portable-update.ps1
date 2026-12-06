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

$backup = 'Unverified portable backup'

$nextStub = Join-Path $root 'Next.cs'
Set-Content -LiteralPath $nextStub -Encoding ascii -Value @'
using System;
class Next {
    static int Main(string[] args) {
        bool resumed = Array.IndexOf(args, "--update-start") >= 0;
        int selected = Array.IndexOf(args, "--profile");
        int root = Array.IndexOf(args, "--wallet-root");
        if (resumed && (selected < 0 || root >= 0 || !args[selected + 1].EndsWith("test profile"))) return 17;
        if (!resumed && (selected >= 0 || root < 0 || !args[root + 1].EndsWith(@"data\profile"))) return 18;
        // A host startup error is fatal to the inner window only on an update.
        return resumed ? 9 : 0;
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
    @{Name = 'failed-handoff'; ExitCode = 9; Resume = $true; Receipt = '0.4.9'},
    @{Name = 'manual-start'; ExitCode = 0; Receipt = '0.4.9'},
    @{Name = 'stale-receipt'; ExitCode = 0; Receipt = '0.4.8'},
    @{Name = 'no-receipt'; ExitCode = 0}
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
        Compile $program @($launcher, $info) ($common + $runtime)
        $nextHash = (Get-FileHash -LiteralPath $program).Hash
        [IO.File]::WriteAllText("$program.old", $backup)
        if ($case.Receipt) {
            [IO.File]::WriteAllText("$program.update-receipt", $case.Receipt)
            [IO.File]::WriteAllText("$program.update-lock", '')
        }

        $start = @{FilePath = $program; WindowStyle = 'Hidden'; PassThru = $true}
        if ($case.Resume) {
            $start.ArgumentList = @('--resume-update-after', '2147483647', '--profile', ('"' + $profile + '"'))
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
        if ((Get-FileHash -LiteralPath $program).Hash -ne $nextHash -or
            [IO.File]::ReadAllText("$program.old") -cne $backup) {
            throw "$($case.Name) changed the launcher or the unverified backup"
        }
        if ($case.Receipt -and [IO.File]::ReadAllText("$program.update-receipt") -cne $case.Receipt) {
            throw "$($case.Name) changed the update receipt"
        }
        "Passed $($case.Name) without promoting the backup"
    }
} finally {
    $env:LOCALAPPDATA = $savedLocal
    $env:APPDATA = $savedRoaming
}
