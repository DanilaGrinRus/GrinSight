# Run on Windows with Windows PowerShell 5.1 after the three release builds.
# -TorBundleStore: where get-tor-bridge-programs.ps1 keeps the checked Tor Expert Bundle.
# -RetiredDirectory: where this run's build-<version>-<id> folder goes once the package is made
#  (nothing is deleted); <folder above the checkout>\out\_to_delete by default.
# -BaseExe: no longer read (the 0.4.6 portable was the donor of lyrebird); still accepted so that
#  callers which pass it keep working.
param(
    [string]$BaseExe,
    [Parameter(Mandatory)][string]$WindowExe,
    [Parameter(Mandatory)][string]$ChainExe,
    [Parameter(Mandatory)][string]$HostExe,
    [Parameter(Mandatory)][string]$OutputDir,
    [Parameter(Mandatory)][string]$MailboxExe,
    [Parameter(Mandatory)][string]$OnionExe,
    [string]$BoardExe,
    [string]$ExchangeExe,
    [string]$TorBundleStore,
    [string]$RetiredDirectory
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'package-version.ps1')
. (Join-Path $PSScriptRoot 'tools-release\windows-crt.ps1')
. (Join-Path $PSScriptRoot 'tools-release\tools-root.ps1')
. (Join-Path $PSScriptRoot 'tools-release\sign-windows.ps1')
if (!$TorBundleStore) { $TorBundleStore = Get-GrinSightTools 'tor-expert-bundle' }
$packageVersion = Get-GrinSightPackageVersion
$version = $packageVersion.display
$mark = Get-GrinSightPackageMark
$name = "GrinSight-$version$mark-windows-x64-portable"
# The program for Tor bridges is not built here: it is the lyrebird of the official Tor Expert
# Bundle, fetched and checked by get-tor-bridge-programs.ps1 (the archive's SHA-256 is pinned
# in tools-release/tor-bundle.txt). Change the two file pins together with the archive's pin.
$torVersion = (ConvertFrom-StringData (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'tools-release\tor-bundle.txt') -Raw -ErrorAction Stop)).version
$torPlatform = 'windows-x86_64'
$torParts = @(
    @{ from = 'tor\pluggable_transports\lyrebird.exe'; to = 'bin\lyrebird.exe'
       sha256 = 'a4db7e0d98079297231b804dee9f530face815bc1127b19636a158eef77a417c' },
    @{ from = 'docs\lyrebird.txt'; to = 'LICENSE-lyrebird.txt'
       sha256 = '93cc0affdffdaed8abca7e19b74fe31c3268d8117ddc45506872a300f77d166b' })
$torReport = @(& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'get-tor-bridge-programs.ps1') `
    -Version $torVersion -Platform $torPlatform -Store $TorBundleStore)
if ($LASTEXITCODE -ne 0) { throw ('The Tor Expert Bundle was not accepted: ' + ($torReport -join ' | ')) }
$torReport | ForEach-Object { Write-Host $_ }
$torFiles = Join-Path (Join-Path (Join-Path $TorBundleStore $torVersion) $torPlatform) 'files'
$project = Split-Path $PSScriptRoot -Parent
$workName = 'build-' + $version + '-' + [guid]::NewGuid().ToString('N').Substring(0,20)
$work = Join-Path $project $workName
$tree = Join-Path $work 'GrinSight'
[void][IO.Directory]::CreateDirectory((Join-Path $tree 'bin'))
try {
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
foreach ($part in $torParts) {
    $dest = Join-Path $tree $part.to
    [IO.File]::Copy((Join-Path $torFiles $part.from), $dest, $false)
    if ((Get-FileHash -LiteralPath $dest -Algorithm SHA256).Hash -ne $part.sha256) {
        throw "The Tor Expert Bundle's $($part.from) differs from the pinned file."
    }
}
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'dist-files\LICENSE-GPL-3.0.txt') -Destination (Join-Path $tree 'LICENSE-GPL-3.0.txt')
$allowed = @('GrinSight.exe','README.txt','LICENSE-GPL-3.0.txt','SHA256SUMS.txt','bin\grinsight-chain.exe',
    'bin\grinsight-mailbox.exe','bin\grinsight-host.exe','bin\grinsight-onion.exe','bin\lyrebird.exe','LICENSE-lyrebird.txt')
$licenses = foreach ($font in 'Onest','Inter','DejaVu','WalletCJK') {
    $font + [Environment]::NewLine + [IO.File]::ReadAllText((Join-Path $PSScriptRoot "ui\app\fonts\LICENSE-$font.txt"))
}
[IO.File]::WriteAllText((Join-Path $tree 'FONT-LICENSES.txt'), ($licenses -join ([Environment]::NewLine * 2)))
[IO.File]::Copy((Join-Path $PSScriptRoot 'dist-files\SKIA-LICENSE.txt'), (Join-Path $tree 'SKIA-LICENSE.txt'), $false)
$allowed += @('FONT-LICENSES.txt','SKIA-LICENSE.txt')
Copy-GrinSightCrt -Destination $tree
$allowed += @((Get-GrinSightCrtPins).Keys)
Copy-Item -LiteralPath $WindowExe -Destination (Join-Path $tree 'GrinSight.exe')
Copy-Item -LiteralPath $ChainExe -Destination (Join-Path $tree 'bin\grinsight-chain.exe')
Copy-Item -LiteralPath $HostExe -Destination (Join-Path $tree 'bin\grinsight-host.exe')
Copy-Item -LiteralPath $MailboxExe -Destination (Join-Path $tree 'bin\grinsight-mailbox.exe')
Copy-Item -LiteralPath $OnionExe -Destination (Join-Path $tree 'bin\grinsight-onion.exe')
if ($BoardExe) {
    Copy-Item -LiteralPath $BoardExe -Destination (Join-Path $tree 'bin\grinsight-board.exe')
    $allowed += 'bin\grinsight-board.exe'
}
if ($ExchangeExe) {
    Copy-Item -LiteralPath $ExchangeExe -Destination (Join-Path $tree 'bin\grinsight-exchange.exe')
    $allowed += 'bin\grinsight-exchange.exe'
}
# The programs built here are signed before their sums are taken. lyrebird keeps the bytes of its
# pinned bundle and the CRT already carries Microsoft's signature.
$own = @($allowed | Where-Object { $_ -eq 'GrinSight.exe' -or $_ -like 'bin\grinsight-*.exe' })
Invoke-GrinSightSign -Path @($own | ForEach-Object { Join-Path $tree $_ })
# README is specific to this candidate.
$readme = Join-Path $tree 'README.txt'
$portableReadme = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'dist-files\README.txt'))
[IO.File]::WriteAllText($readme,("GrinSight $version - Windows x64 portable wallet." + [Environment]::NewLine +
    "A new Mainnet profile starts from the built-in checkpoint and checks the bundled history sample." + [Environment]::NewLine +
    "You can also check the headers from network genesis. After a successful check the wallet can resume from its local checkpoint." + [Environment]::NewLine +
    "Wallet Settings contains checkpoint import, export, verification from the first block, and the wallet output scan. Each action has a help button." + [Environment]::NewLine +
    "To move a checkpoint, save one .gshp file in Settings, then select it on the receiving wallet. For an older two-file export, select checkpoint.json with history.proof alongside it. Unlock after import to continue from the verified checkpoint." + [Environment]::NewLine +
    "Chain freshness and payment confirmation are checked separately." + [Environment]::NewLine +
    "When sending a payment or issuing an invoice, keep the wallet open and unlocked until the exchange finishes. After a restart, check unfinished payments before starting a new exchange. A saved final transaction can be sent again." + [Environment]::NewLine +
    [Environment]::NewLine + $portableReadme))
Assert-GrinSightCrt -Directory $tree
$catalog = foreach ($rel in ($allowed | Sort-Object)) {
    if ($rel -ne 'SHA256SUMS.txt') {
        (Get-FileHash -LiteralPath (Join-Path $tree $rel)).Hash.ToLowerInvariant() + '  ' + $rel.Replace('\','/')
    }
}
[IO.File]::WriteAllLines((Join-Path $tree 'SHA256SUMS.txt'),[string[]]$catalog)
$zipFile = Join-Path $work "$name.zip"
$archive = [IO.Compression.ZipFile]::Open($zipFile,[IO.Compression.ZipArchiveMode]::Create)
try {
    foreach ($rel in ($allowed | Sort-Object)) {
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive,(Join-Path $tree $rel),('GrinSight/'+$rel.Replace('\','/')))
    }
} finally { $archive.Dispose() }
[IO.File]::WriteAllText((Join-Path $work 'SHA256SUMS.txt'),((Get-FileHash -LiteralPath $zipFile).Hash.ToLowerInvariant() + "  $name.zip"))
$lines = @(& (Join-Path $PSScriptRoot 'run-onefile.ps1') -Version $version -Release $workName -Mark $mark)
$result = @($lines | Where-Object { $_ -like 'ONEFILE=*' })
if ($result.Count -ne 1) { throw 'No unambiguous portable executable produced.' }
[void][IO.Directory]::CreateDirectory($OutputDir)
$exe = Join-Path $OutputDir "$name.exe"
[IO.File]::Copy($result[0].Substring(8),$exe,$false)
Invoke-GrinSightSign -Path $exe
Write-Output ("PACKAGED=" + $exe)
} finally {
    # The package is out of this folder by now (or the run failed): move the folder out of the
    # checkout. A move, never a delete; a folder that cannot be moved stays where it is.
    try {
        if (!$RetiredDirectory) { $RetiredDirectory = Join-Path (Split-Path $project -Parent) 'out\_to_delete' }
        $retired = Join-Path ([IO.Directory]::CreateDirectory($RetiredDirectory).FullName) $workName
        $workItem = Get-Item -LiteralPath $work -Force
        if ($workItem.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'The build folder is a reparse point.' }
        [IO.Directory]::Move($workItem.FullName, $retired)
        Write-Host "RETIRED_BUILD_FOLDER=$retired"
    } catch {
        Write-Warning "Could not move the build folder '$work' out of the checkout: $_" -WarningAction Continue
    }
}
