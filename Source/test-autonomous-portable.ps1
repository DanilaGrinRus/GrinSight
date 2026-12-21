# Isolated offline smoke test of the delivered one-file executable. No existing profiles.
param([Parameter(Mandatory)][string]$Executable,[Parameter(Mandatory)][string]$QaUi,[string]$TestRoot = [IO.Path]::GetTempPath())
$ErrorActionPreference = 'Stop'
$exe = (Resolve-Path -LiteralPath $Executable).Path
. (Join-Path $PSScriptRoot 'package-version.ps1')
. (Join-Path $PSScriptRoot 'tools-release\windows-crt.ps1')
$skiaLicenseHash = (Get-FileHash -LiteralPath (Join-Path $PSScriptRoot 'dist-files\SKIA-LICENSE.txt') -Algorithm SHA256).Hash
function Assert-PreparedPortable([string]$Directory) {
    Assert-GrinSightCrt -Directory $Directory
    if ((Get-FileHash -LiteralPath (Join-Path $Directory 'SKIA-LICENSE.txt') -Algorithm SHA256).Hash -ne $skiaLicenseHash) {
        throw 'Skia license mismatch in the prepared portable.'
    }
}
$packageVersion = Get-GrinSightPackageVersion
$version = $packageVersion.display
if ((Get-Item -LiteralPath $exe).VersionInfo.ProductVersion -ne $version) {throw 'Unexpected product version'}
$test = [IO.Directory]::CreateDirectory((Join-Path $TestRoot ('gs-smoke-' + [guid]::NewGuid().ToString('N')))).FullName
$start = [Diagnostics.ProcessStartInfo]::new()
$start.FileName = $exe
$start.WorkingDirectory = $test
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
$local = Join-Path $test 'local'
[void][IO.Directory]::CreateDirectory($local)
$start.EnvironmentVariables['LOCALAPPDATA'] = $local
$roaming = [IO.Directory]::CreateDirectory((Join-Path $test 'roaming')).FullName
$start.EnvironmentVariables['APPDATA'] = $roaming
$argsForScenario = '--scenario "{0}\checks" --profile "{0}\profiles" --guard-dir "{0}\guard"' -f $test
$pair = Join-Path $test 'received checkpoint'
[void][IO.Directory]::CreateDirectory($pair)
$fixtures = Join-Path $PSScriptRoot 'chain\headers\points'
Copy-Item -LiteralPath (Join-Path $fixtures 'main.json') -Destination (Join-Path $pair 'checkpoint.json')
Copy-Item -LiteralPath (Join-Path $fixtures 'main.history') -Destination (Join-Path $pair 'history.proof')
$runtime = $null
foreach ($mode in @('--prepare-only', ('--verify-checkpoint main "{0}"' -f $pair),
                    ('--verify-checkpoint test "{0}"' -f $pair), '--check-install', $argsForScenario)) {
    $scenario = $mode -eq $argsForScenario
    if ($scenario) {
        $start.FileName = (Resolve-Path -LiteralPath $QaUi).Path
        $qaDirectory = [IO.Path]::GetDirectoryName($start.FileName)
        Assert-GrinSightCrt -Directory $qaDirectory
        $mode += ' --host "{0}\bin\grinsight-host.exe"' -f $runtime
    }
    $expected = if ($mode.StartsWith('--verify-checkpoint test')) {1} else {0}
    $prepare = $mode -eq '--prepare-only'
    $start.Arguments = $mode
    $start.RedirectStandardOutput = $prepare -or $mode.StartsWith('--verify-checkpoint')
    $start.StandardOutputEncoding = if ($start.RedirectStandardOutput) { [Text.Encoding]::UTF8 }
    $start.RedirectStandardError = $true
    $proc = [Diagnostics.Process]::Start($start)
    try {
        $answer = if ($start.RedirectStandardOutput) { $proc.StandardOutput.ReadToEndAsync() }
        $failure = $proc.StandardError.ReadToEndAsync()
        if (!$proc.WaitForExit(300000)) {
            try { $proc.Kill() } catch {}
            throw "Timeout in $mode"
        }
        $code = $proc.ExitCode
        if ($prepare -and $code -ne 0) {
            throw "Portable preparation failed in $test. Choose a shorter private smoke-test root if needed. $($failure.GetAwaiter().GetResult())"
        }
        if ($code -ne $expected) {throw "Exit $code in $mode, expected $expected. Inspect $test\checks\scenario.log. $($failure.GetAwaiter().GetResult())"}
        # The packaged window checks its loaded DLL paths before returning.
        if ($mode -eq '--check-install') { Write-Output 'UI_LOCAL_CRT_VERIFIED=1' }
        if ($prepare) {
            $prepared = @($answer.GetAwaiter().GetResult() -split '\r?\n' | Where-Object { $_ -like 'PORTABLE_RUNTIME=*' })
            if ($prepared.Count -ne 1) { throw 'The portable launcher did not report its runtime path' }
            $runtime = [IO.Path]::GetFullPath($prepared[0].Substring('PORTABLE_RUNTIME='.Length))
            $cache = Join-Path $local 'GrinSight\portable-runtime'
            if ([IO.Path]::GetDirectoryName($runtime) -ne $cache -or ![IO.Directory]::Exists($runtime)) {
                throw 'The prepared runtime is outside the isolated portable cache or is missing'
            }
            Assert-PreparedPortable $runtime
        }
        if ($mode.StartsWith('--verify-checkpoint main') -and
            $answer.GetAwaiter().GetResult() -notmatch 'GSHP1 sample verified: height=4115520 hash=000622ed34fb7c40c407c79d70b27bcf5841d1c2893da88c191779b7b4761482 samples=420') {
            throw 'The portable verifier did not return the expected Mainnet checkpoint'
        }
    } finally {$proc.Dispose()}
}
# A launcher meeting a folder owned by another build can still prepare its
# cache in the compatibility location without writing to the other folder.
$otherLocal = [IO.Directory]::CreateDirectory((Join-Path $test 'foreign-local')).FullName
$foreign = [IO.Directory]::CreateDirectory((Join-Path $otherLocal 'GrinSight')).FullName
$sentinel = Join-Path $foreign 'owner.txt'
[IO.File]::WriteAllText($sentinel, 'another application')
$start.EnvironmentVariables['LOCALAPPDATA'] = $otherLocal
$start.FileName = $exe
$start.Arguments = '--prepare-only'
$start.RedirectStandardOutput = $true
$start.StandardOutputEncoding = [Text.Encoding]::UTF8
$start.RedirectStandardError = $true
$proc = [Diagnostics.Process]::Start($start)
try {
    $answer = $proc.StandardOutput.ReadToEndAsync()
    $failure = $proc.StandardError.ReadToEndAsync()
    if (!$proc.WaitForExit(300000)) {
        try { $proc.Kill() } catch {}
        throw 'Timeout preparing the portable with an occupied data root'
    }
    $fallback = Join-Path $otherLocal 'GrinSightLight\portable-runtime'
    $line = @($answer.GetAwaiter().GetResult() -split '\r?\n' | Where-Object { $_ -like 'PORTABLE_RUNTIME=*' })
    if ($proc.ExitCode -ne 0 -or $line.Count -ne 1) {
        throw ('Portable compatibility cache failed: ' + $failure.GetAwaiter().GetResult())
    }
    $cachePath = [IO.Path]::GetFullPath($line[0].Substring('PORTABLE_RUNTIME='.Length))
    if ([IO.Path]::GetDirectoryName($cachePath) -ne $fallback) {
        throw 'Portable did not fall back on a foreign data root'
    }
    Assert-PreparedPortable $cachePath
    if (@(Get-ChildItem -LiteralPath $foreign -Force).Count -ne 1 -or
        [IO.File]::ReadAllText($sentinel) -ne 'another application') {
        throw 'Portable modified the foreign data root'
    }
} finally { $proc.Dispose() }
Write-Output 'FOREIGN_PORTABLE_DATA_UNCHANGED=1'
# Only damage the test's secondary cache, after the ownership check.
foreach ($extra in $false, $true) {
    if ($extra) {
        $unexpected = Join-Path $cachePath 'bin\extra.dll'
        [IO.File]::WriteAllText($unexpected, 'not a catalogued library')
    } else {
        [IO.File]::WriteAllText((Join-Path $cachePath 'msvcp140.dll'), 'damaged')
    }
    $proc = [Diagnostics.Process]::Start($start)
    try {
        $failure = $proc.StandardError.ReadToEndAsync()
        $answer = $proc.StandardOutput.ReadToEndAsync()
        if (!$proc.WaitForExit(30000)) {
            try { $proc.Kill() } catch {}
            throw 'Timeout checking CRT repair in test cache'
        }
        if ($extra) {
            if ($proc.ExitCode -ne 1 -or $failure.GetAwaiter().GetResult() -notmatch 'Unexpected DLL') {
                throw 'Portable did not reject an uncatalogued DLL'
            }
        } else {
            if ($proc.ExitCode -ne 0) { throw 'Portable failed to repair its cached CRT' }
            Assert-PreparedPortable $cachePath
        }
    } finally { $proc.Dispose() }
}
Write-Output 'PORTABLE_CRT_REPAIR_AND_REJECTION=1'
$log = Join-Path $test 'checks\scenario.log'
if (!(Test-Path -LiteralPath $log -PathType Leaf)) {throw 'Missing scenario log'}
Get-Content -LiteralPath $log -Tail 1
Write-Output "SCENARIO_LOG=$log"
Write-Output "PORTABLE_RUNTIME=$runtime"
