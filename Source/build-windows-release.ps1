# Build and check the complete Windows release from the selected checkout.
# -BaselinePortable is no longer read: the Tor bridge program and its license now come from the
# pinned Tor Expert Bundle. The parameter stays so that existing command lines keep working.
param([ValidateSet('Core','Portable','All')][string]$Phase = 'All',
      [string]$BaselinePortable,
      [Parameter(Mandatory)][string]$OutputDirectory,
      [string]$BuildCache = 'C:\DHW\dist',
      [string]$SmokeRoot = [IO.Path]::GetTempPath(),
      [switch]$WithExchange)
$ErrorActionPreference = 'Stop'
$source = $PSScriptRoot
. (Join-Path $PSScriptRoot 'package-version.ps1')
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
$jobs = @(
    @{crate='paycore\host'; target='target-host'; bin='fly-paycore-host'; features=$hostFeatures},
    @{crate='chain\fly-chain'; target='target-chain'; bin='fly-chain'},
    @{crate='onion'; target='target-chain'; bin='fly-onion'},
    @{crate='transport\mailbox-nostr'; target='target-mailbox'; bin='fly-mailbox'},
    @{crate='transport\board-nostr'; target='target-mailbox'; bin='fly-board'})
if ($WithExchange) { $jobs += @{crate='transport\exchange-orkoswap'; target='target-mailbox'; bin='fly-exchange'} }
if ($Phase -ne 'Core') { $jobs += @{crate='ui\app'; target='target-ui'; bin='fly-ui'} }
$previousTargetDir = $env:CARGO_TARGET_DIR
$previousEncodedFlags = $env:CARGO_ENCODED_RUSTFLAGS
$previousNativeFlags = $env:_CL_
$flagSeparator = [string][char]31
$pathCheck = Join-Path $source 'tools-release\build-paths.py'
$stage = $null
$cargoRoot = $BuildCache
if ($Phase -ne 'Core') {
    $cachePath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($BuildCache)
    $stage = Join-Path $cachePath ('release-' + $version + '-' + [Guid]::NewGuid().ToString('N'))
    if (Test-Path -LiteralPath $stage) { throw 'Release staging directory already exists.' }
    $null = [IO.Directory]::CreateDirectory($stage)
    $cargoRoot = Join-Path $stage 'cargo-targets'
}
# An explicit target keeps these flags out of host build scripts and proc macros.
try {
    $encoded = & py -3 $pathCheck json $cargoRoot
    if ($LASTEXITCODE -ne 0) { throw 'Cannot prepare release path mappings.' }
    [string[]]$flags = ConvertFrom-Json -InputObject $encoded
    $native = & py -3 $pathCheck msvc $cargoRoot
    if ($LASTEXITCODE -ne 0) { throw 'Cannot prepare MSVC path mappings.' }
    $env:_CL_ = ($previousNativeFlags + ' ' + (ConvertFrom-Json -InputObject $native)).Trim()
    $env:CARGO_ENCODED_RUSTFLAGS = ($flags + @('-C', 'target-feature=+crt-static')) -join $flagSeparator
    try {
        foreach ($job in $jobs) {
            Push-Location (Join-Path $source $job.crate)
            try {
                $env:CARGO_TARGET_DIR = Join-Path $cargoRoot $job.target
                $features = if ($job.features) { @('--features', ($job.features -join ',')) } else { @() }
                $ui = $job.bin -eq 'fly-ui'
                $limit = if ($ui) { @('--jobs', '1') } else { @() }
                & cargo build --offline --locked --release --target $windowsTarget --bin $job.bin @features @limit
                if ($LASTEXITCODE -ne 0) { throw "Build failed: $($job.bin)" }
                if ($ui) {
                    & py -3 "$source\ui\app\layout\stages\check.py" --dep-info "$env:CARGO_TARGET_DIR\$windowsTarget\release\fly-ui.d"
                    if ($LASTEXITCODE -ne 0) { throw 'Slint layout check failed.' }
                }
            } finally { Pop-Location }
        }
    } finally {
        $env:CARGO_TARGET_DIR = $previousTargetDir
        $env:CARGO_ENCODED_RUSTFLAGS = $previousEncodedFlags
        $env:_CL_ = $previousNativeFlags
    }
    if ($Phase -eq 'Core') { return }
    $argsForPack = @{
        OutputDir=$stage
        WindowExe="$cargoRoot\target-ui\$windowsTarget\release\fly-ui.exe"
        HostExe="$cargoRoot\target-host\$windowsTarget\release\fly-paycore-host.exe"
        ChainExe="$cargoRoot\target-chain\$windowsTarget\release\fly-chain.exe"
        MailboxExe="$cargoRoot\target-mailbox\$windowsTarget\release\fly-mailbox.exe"
        OnionExe="$cargoRoot\target-chain\$windowsTarget\release\fly-onion.exe"
        BoardExe="$cargoRoot\target-mailbox\$windowsTarget\release\fly-board.exe"
    }
    if ($WithExchange) { $argsForPack.ExchangeExe = "$cargoRoot\target-mailbox\$windowsTarget\release\fly-exchange.exe" }
    & "$source\run-autonomous-portable.ps1" @argsForPack
} finally {
    if ($stage) {
        try {
            if (Test-Path -LiteralPath $cargoRoot) {
                # Delete only this build's target tree. Directory.Delete skips traversing reparse points within it.
                $targetDirectory = Get-Item -LiteralPath $cargoRoot -Force
                if ($targetDirectory -isnot [IO.DirectoryInfo] -or $targetDirectory.Parent.FullName -ine $stage) {
                    throw 'Cargo target directory is outside release staging.'
                }
                for ($directory = $targetDirectory; $null -ne $directory; $directory = $directory.Parent) {
                    if ($directory.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                        throw 'Cargo target path contains a reparse point.'
                    }
                }
                [IO.Directory]::Delete($targetDirectory.FullName, $true)
            }
        } catch {
            Write-Warning "Could not remove release Cargo targets at '$cargoRoot': $_" -WarningAction Continue
        }
    }
}
$mark = Get-GrinSightPackageMark
$portableName = "GrinSight-$version$mark-windows-x64-portable.exe"
$portable = Join-Path $stage $portableName
$smokeLog = @(& "$source\test-autonomous-portable.ps1" -Executable $portable -TestRoot $SmokeRoot)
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
$log = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$source\run-installer.ps1" -RuntimeDirectory $runtime -OutputDirectory $stage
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
