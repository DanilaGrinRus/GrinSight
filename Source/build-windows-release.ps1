# Build and check the complete Windows release from the selected checkout.
# -BaselinePortable is no longer read: the Tor bridge program and its license now come from the
# pinned Tor Expert Bundle. The parameter stays so that existing command lines keep working.
param([ValidateSet('Core','Portable','All')][string]$Phase = 'All',
      [string]$BaselinePortable,
      [Parameter(Mandatory)][string]$OutputDirectory,
      [string]$BuildCache = (Join-Path (Split-Path -Parent $PSScriptRoot) '.build'),
      [string]$SmokeRoot = [IO.Path]::GetTempPath(),
      [switch]$WithExchange)
$ErrorActionPreference = 'Stop'
$source = $PSScriptRoot
. (Join-Path $PSScriptRoot 'package-version.ps1')
. (Join-Path $source 'tools-release\windows-crt.ps1')
. (Join-Path $source 'tools-release\windows-skia.ps1')
. (Join-Path $source 'tools-release\build-lanes.ps1')
$packageVersion = Get-GrinSightPackageVersion
$version = $packageVersion.display
$windowsTarget = 'x86_64-pc-windows-msvc'
$buildRecord = $null
if ($env:GRINSIGHT_RELEASE_SOURCE_TREE -and $Phase -ne 'Core') {
    $buildRecord = Join-Path $source 'tools-release\build-record.py'
    & py -3 $buildRecord begin
    if ($LASTEXITCODE -ne 0) { throw 'Release input verification failed.' }
}
$hostFeatures = @()
if ($env:GRINSIGHT_RELEASE_SOURCE_TREE) { $hostFeatures += 'release-package' }
if ($WithExchange) { $hostFeatures += 'exchange-orkoswap' }
$programs = @(
    @{crate='paycore\host'; bin='fly-paycore-host'; features=$hostFeatures; lane=0},
    @{crate='chain\fly-chain'; bin='fly-chain'; lane=1},
    @{crate='transport\mailbox-nostr'; bin='fly-mailbox'; lane=2},
    @{crate='onion'; bin='fly-onion'; lane=2},
    @{crate='transport\board-nostr'; bin='fly-board'; lane=1})
if ($WithExchange) { $programs += @{crate='transport\exchange-orkoswap'; bin='fly-exchange'; lane=0} }
# The window uses the CRT differently. In a shared folder both sides would discard each other's libraries.
$jobs = if ($Phase -ne 'Core') { @(@{crate='ui\app'; target='target-ui'; bin='fly-ui'}) } else { @() }
$previousTargetDir = $env:CARGO_TARGET_DIR
$previousEncodedFlags = $env:CARGO_ENCODED_RUSTFLAGS
$previousNativeFlags = $env:_CL_
$flagSeparator = [string][char]31
$pathCheck = Join-Path $source 'tools-release\build-paths.py'
$stage = $null
$cachePath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($BuildCache)
$cargoRoot = Join-Path $cachePath 'cargo-windows'
$null = [IO.Directory]::CreateDirectory($cargoRoot)
if ($Phase -ne 'Core') {
    $stage = Join-Path $cachePath ('release-' + $version + '-' + [Guid]::NewGuid().ToString('N'))
    if (Test-Path -LiteralPath $stage) { throw 'Release staging directory already exists.' }
    $null = [IO.Directory]::CreateDirectory($stage)
}
# Keep the cache exclusive until packaging has copied all binaries.
$cacheLock = [IO.File]::Open((Join-Path $cargoRoot 'build.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
# An explicit target keeps these flags out of host build scripts and proc macros.
try {
    $encoded = & py -3 $pathCheck json $cargoRoot
    if ($LASTEXITCODE -ne 0) { throw 'Cannot prepare release path mappings.' }
    [string[]]$flags = ConvertFrom-Json -InputObject $encoded
    $native = & py -3 $pathCheck msvc $cargoRoot
    if ($LASTEXITCODE -ne 0) { throw 'Cannot prepare MSVC path mappings.' }
    $env:_CL_ = ($previousNativeFlags + ' ' + (ConvertFrom-Json -InputObject $native)).Trim()
    $skiaEnvironment = $null
    try {
        $env:CARGO_ENCODED_RUSTFLAGS = ($flags + @('-C', 'target-feature=+crt-static')) -join $flagSeparator
        Invoke-GrinSightLanes -Target (Join-Path $cargoRoot 'target-core') -Triple $windowsTarget -Logs $cargoRoot -Builds @(
            $programs | ForEach-Object {
                $extra = @('--bin', $_.bin)
                if ($_.features) { $extra += '--features', ($_.features -join ',') }
                @{name=$_.bin; dir=(Join-Path $source $_.crate); bin="$($_.bin).exe"; cargo=$extra; lane=$_.lane}
            })
        foreach ($job in $jobs) {
            Push-Location (Join-Path $source $job.crate)
            try {
                $env:CARGO_TARGET_DIR = Join-Path $cargoRoot $job.target
                $features = @()
                $ui = $job.bin -eq 'fly-ui'
                $env:CARGO_ENCODED_RUSTFLAGS = ($flags + @('-C', 'target-feature=-crt-static')) -join $flagSeparator
                $limit = & py -3 "$source\tools-release\build-jobs.py" ui
                if ($LASTEXITCODE -ne 0 -or $limit -notmatch '^[1-8]$') { throw 'Invalid build job count.' }
                if ($ui) {
                    Copy-GrinSightCrt -Destination $stage
                    $receipt = Join-Path $stage 'SKIA-INPUTS.txt'
                    $skiaEnvironment = Set-GrinSightWindowsSkia -StageDirectory (Join-Path $cargoRoot 'skia') -Receipt $receipt
                    Get-Content -LiteralPath $receipt
                    & py -3 "$source\ui\app\layout\generate.py" --target $windowsTarget --locked
                    if ($LASTEXITCODE -ne 0) { throw 'Generating the window code failed.' }
                    # Build the QA driver first, then restore the production binary in Cargo's output.
                    & cargo build --offline --locked --release --target $windowsTarget --bin fly-ui --features qa-tools --jobs $limit --timings
                    if ($LASTEXITCODE -ne 0) { throw 'QA driver build failed' }
                    $qaUi = Join-Path $stage 'qa-ui.exe'
                    [IO.File]::Copy("$env:CARGO_TARGET_DIR\$windowsTarget\release\fly-ui.exe", $qaUi)
                }
                $watch = [Diagnostics.Stopwatch]::StartNew()
                & cargo build --offline --locked --release --target $windowsTarget --bin $job.bin @features --jobs $limit --timings
                if ($LASTEXITCODE -ne 0) { throw "Build failed: $($job.bin)" }
                Write-Host "$($job.bin) jobs=$limit seconds=$([int]$watch.Elapsed.TotalSeconds)"
                if ($ui) {
                    & py -3 "$source\ui\app\layout\check.py" --dep-info "$env:CARGO_TARGET_DIR\$windowsTarget\release\fly-ui.d"
                    if ($LASTEXITCODE -ne 0) { throw 'Slint layout check failed.' }
                }
            } finally { Pop-Location }
        }
    } finally {
        Restore-GrinSightWindowsSkia $skiaEnvironment
        $env:CARGO_TARGET_DIR = $previousTargetDir
        $env:CARGO_ENCODED_RUSTFLAGS = $previousEncodedFlags
        $env:_CL_ = $previousNativeFlags
    }
    if ($Phase -eq 'Core') { return }
    $argsForPack = @{
        OutputDir=$stage
        WindowExe="$cargoRoot\target-ui\$windowsTarget\release\fly-ui.exe"
        HostExe="$cargoRoot\target-core\$windowsTarget\release\fly-paycore-host.exe"
        ChainExe="$cargoRoot\target-core\$windowsTarget\release\fly-chain.exe"
        MailboxExe="$cargoRoot\target-core\$windowsTarget\release\fly-mailbox.exe"
        OnionExe="$cargoRoot\target-core\$windowsTarget\release\fly-onion.exe"
        BoardExe="$cargoRoot\target-core\$windowsTarget\release\fly-board.exe"
    }
    if ($WithExchange) { $argsForPack.ExchangeExe = "$cargoRoot\target-core\$windowsTarget\release\fly-exchange.exe" }
    & "$source\run-autonomous-portable.ps1" @argsForPack
} finally {
    $cacheLock.Dispose()
}
$mark = Get-GrinSightPackageMark
$portableName = "GrinSight-$version$mark-windows-x64-portable.exe"
$portable = Join-Path $stage $portableName
$smokeLog = @(& "$source\test-autonomous-portable.ps1" -Executable $portable -TestRoot $SmokeRoot -QaUi $qaUi)
$smokeLog | ForEach-Object { Write-Output $_ }
$dest = [IO.Directory]::CreateDirectory($OutputDirectory).FullName
function Deliver([string]$from, [string]$name) {
    $to = Join-Path $dest $name
    if (Test-Path -LiteralPath $to) { throw "Output file already exists: $name" }
    [IO.File]::Copy($from, $to, $false)
    if ((Get-FileHash -LiteralPath $from).Hash -ne (Get-FileHash -LiteralPath $to).Hash) {
        throw "Copy digest differs: $name"
    }
    Write-Output "CHECKED=$to"
}
$prepared = @($smokeLog | Where-Object { $_ -like 'PORTABLE_RUNTIME=*' })
if ($prepared.Count -ne 1) { throw 'Expected one prepared portable runtime path' }
$runtime = $prepared[0].Substring('PORTABLE_RUNTIME='.Length)
& py -3 "$source\tools-release\check-webtunnel.py" "$runtime\bin\lyrebird.exe"
if ($LASTEXITCODE -ne 0) { throw 'Packaged WebTunnel helper failed its startup check' }
# Both the installer and portable use these exact payload files.
$payload = @(Get-ChildItem -LiteralPath $runtime -Recurse -File |
    Where-Object { $_.Extension -in '.exe', '.dll' } | ForEach-Object FullName)
if (!$payload.Count) { throw 'No Windows runtime binaries to check.' }
& py -3 $pathCheck check $cargoRoot $portable @payload
if ($LASTEXITCODE -ne 0) { throw 'Windows runtime contains build paths.' }
$verifyRuntime = "$source\tools-release\verify-windows-runtime.ps1"
Deliver $receipt 'SKIA-INPUTS.txt'
if ($Phase -eq 'Portable') {
    & $verifyRuntime -RuntimeDirectory $runtime -BinaryPath $portable
    Deliver $portable $portableName
    & "$source\tools-release\write-sums.ps1" -ReleaseDirectory $dest -AssetName $portableName
    if ($buildRecord) {
        & py -3 $buildRecord record $version windows-x64 (Join-Path $dest $portableName)
        if ($LASTEXITCODE -ne 0) { throw 'Could not record the portable build.' }
    }
    return
}
$log = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$source\run-installer.ps1" -RuntimeDirectory $runtime -OutputDirectory $stage -QaUi $qaUi
$log | ForEach-Object { Write-Output $_ }
if ($LASTEXITCODE -ne 0) { throw 'Windows setup check failed' }
$passed = @($log | Where-Object { $_ -like 'BUILT_SETUP=*' })
if ($passed.Count -ne 1) { throw 'Setup compilation did not report one installer' }
$setupName = "GrinSight-$version$mark-windows-x64-setup.exe"
$setup = $passed[0].Substring('BUILT_SETUP='.Length)
& py -3 $pathCheck check $cargoRoot $setup
if ($LASTEXITCODE -ne 0) { throw 'Setup contains build paths.' }
& $verifyRuntime -RuntimeDirectory $runtime -BinaryPath $portable,$setup
Deliver $portable $portableName
Deliver $setup $setupName
& "$source\tools-release\write-sums.ps1" -ReleaseDirectory $dest -AssetName $portableName, $setupName
if ($buildRecord) {
    & py -3 $buildRecord record $version windows-x64 (Join-Path $dest $portableName) (Join-Path $dest $setupName)
    if ($LASTEXITCODE -ne 0) { throw 'Could not record the Windows builds.' }
}
