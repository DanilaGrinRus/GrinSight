# The live scripts must hand a failed check to their caller as a non-zero exit code.
# Nothing is built and no network is used: each script runs as a copy in a temporary tree whose
# "cargo" and built programs are stand-ins that only return the exit code they are told to.
# Run: powershell -NoProfile -ExecutionPolicy Bypass -File Source\tools-audit\test-live-exit-codes.ps1
$ErrorActionPreference = 'Stop'
$live = Join-Path (Split-Path -Parent $PSScriptRoot) 'scripts\live'
# name = arguments; the two that ask for a phrase get none here and must report that as a failure
$scripts = [ordered]@{
    'blocks' = @(); 'headers' = @(); 'old' = @(); 'select' = @(); 'state' = @(); 'tor-send' = @()
    'segments' = @(); 'tor' = @(); 'chain-host' = @(); 'host' = @(); 'relay' = @()
    'payment' = @('-Network', 'test'); 'restore' = @('-Network', 'test')
}
$needPhrase = @('payment', 'restore')
# this one builds nothing apart from its test, so a failed build cannot reach it
$noBuild = @('tor')
$box = Join-Path ([IO.Path]::GetTempPath()) ('grinsight-live-exit-' + [Guid]::NewGuid().ToString('N'))
$bin = Join-Path $box 'bin'
$copies = Join-Path $box 'Source\scripts\live'
$null = New-Item -ItemType Directory -Path $bin, $copies
$failures = @()
try {
    [IO.File]::WriteAllText((Join-Path $bin 'cargo.cmd'), (@(
        '@echo off'
        'if "%1"=="build" exit /b %FAKE_BUILD%'
        'echo %* | findstr /c:"--no-run" >nul && exit /b %FAKE_BUILD%'
        'echo test result: stand-in'
        'exit /b %FAKE_TEST%') -join "`r`n"))
    $code = 'class P { static int Main() { return int.Parse(System.Environment.GetEnvironmentVariable("FAKE_PROGRAM")); } }'
    $programSource = Join-Path $box 'program.cs'
    [IO.File]::WriteAllText($programSource, $code)
    $program = Join-Path $box 'program.exe'
    $compiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    $null = & $compiler /nologo "/out:$program" $programSource
    if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $program)) { throw 'Cannot make the stand-in program.' }
    foreach ($crate in 'chain\fly-chain', 'paycore\host', 'transport\mailbox-nostr') {
        $null = New-Item -ItemType Directory -Path (Join-Path $box "Source\$crate")
    }
    foreach ($target in 'target', 'target-proofs', 'target-transport') {
        foreach ($profile in 'release', 'debug') {
            $folder = Join-Path $box "Source\$target\$profile"
            $null = New-Item -ItemType Directory -Path $folder
            foreach ($name in 'fly-chain.exe', 'fly-mailbox.exe') { Copy-Item -LiteralPath $program -Destination (Join-Path $folder $name) }
        }
    }
    $cases = @(
        @{ name = 'the check fails'; build = 0; test = 101; program = 3; pass = $false }
        @{ name = 'the build fails'; build = 101; test = 0; program = 0; pass = $false }
        @{ name = 'everything passes'; build = 0; test = 0; program = 0; pass = $true })
    $path = $env:PATH
    foreach ($name in $scripts.Keys) {
        $file = "run-live-$name-test.ps1"
        Copy-Item -LiteralPath (Join-Path $live $file) -Destination $copies
        foreach ($case in $cases) {
            $env:PATH = "$bin;$path"
            $env:FAKE_BUILD = "$($case.build)"; $env:FAKE_TEST = "$($case.test)"; $env:FAKE_PROGRAM = "$($case.program)"
            $arguments = @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $copies $file)) + $scripts[$name]
            $ErrorActionPreference = 'Continue'
            $null = $null | & powershell.exe @arguments 2>&1
            $exit = $LASTEXITCODE
            $ErrorActionPreference = 'Stop'
            $env:PATH = $path
            $mustPass = ($case.pass -or ($case.build -ne 0 -and $noBuild -contains $name)) -and ($needPhrase -notcontains $name)
            $good = if ($mustPass) { $exit -eq 0 } else { $exit -ne 0 }
            $line = "{0} {1}: {2}: exit={3}" -f $(if ($good) { 'PASS' } else { 'FAIL' }), $file, $case.name, $exit
            Write-Output $line
            if (!$good) { $failures += $line }
        }
    }
} finally {
    Remove-Item Env:FAKE_BUILD, Env:FAKE_TEST, Env:FAKE_PROGRAM -ErrorAction SilentlyContinue
    $made = Get-Item -LiteralPath $box
    if ($made.Name -like 'grinsight-live-exit-*' -and !($made.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        [IO.Directory]::Delete($made.FullName, $true)
    }
}
Write-Output ("{0} failed of {1}" -f $failures.Count, ($scripts.Count * 3))
if ($failures.Count) { exit 1 }
exit 0
