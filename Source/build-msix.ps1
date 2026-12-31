# Pack the checked Windows files into an MSIX package. It is not signed here: the
# Microsoft Store signs it itself, and outside the Store the owner signs it with a
# certificate whose subject is exactly -Publisher. Installs and starts nothing.
#   -RuntimeDirectory   the portable runtime of build-windows-release.ps1
#   -ExtraDirectory     its installer-files: README.txt and installed.txt
param([Parameter(Mandatory)][string]$RuntimeDirectory,
      [Parameter(Mandatory)][string]$ExtraDirectory,
      [Parameter(Mandatory)][string]$OutputDirectory,
      [string]$Name = 'GrinSight.Wallet',
      [string]$Publisher = 'CN=GrinSight',
      [string]$PublisherDisplayName = 'GrinSight',
      [string]$MakeAppx)
$ErrorActionPreference = 'Stop'
$core = $PSScriptRoot
. (Join-Path $core 'package-version.ps1')
. (Join-Path $core 'tools-release\windows-crt.ps1')
$packageVersion = Get-GrinSightPackageVersion
function Sha($path) { (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() }
if (!$MakeAppx) {
    $MakeAppx = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" -ErrorAction SilentlyContinue |
        Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1 -ExpandProperty FullName
}
if (!$MakeAppx -or !(Test-Path -LiteralPath $MakeAppx -PathType Leaf)) { throw 'makeappx.exe of the Windows SDK is required.' }

$from = (Get-Item -LiteralPath $RuntimeDirectory).FullName
$extra = (Get-Item -LiteralPath $ExtraDirectory).FullName
Assert-GrinSightCrt -Directory $from
$required = @('GrinSight.exe', 'bin\grinsight-host.exe', 'bin\grinsight-chain.exe', 'bin\grinsight-mailbox.exe', 'bin\grinsight-onion.exe',
    'bin\grinsight-board.exe', 'bin\grinsight-exchange.exe', 'bin\lyrebird.exe', 'LICENSE-GPL-3.0.txt', 'LICENSE-lyrebird.txt', 'SKIA-LICENSE.txt') + @((Get-GrinSightCrtPins).Keys)
$optional = @('FONT-LICENSES.txt')
$sums = @{}
Get-Content -LiteralPath (Join-Path $from 'SHA256SUMS.txt') | ForEach-Object {
    if ($_ -match '^([0-9a-f]{64})  (.+)$') { $sums[$Matches[2].Replace('/', '\')] = $Matches[1] }
}

$null = [IO.Directory]::CreateDirectory($OutputDirectory)
$out = (Get-Item -LiteralPath $OutputDirectory).FullName
$file = "GrinSight-$($packageVersion.display)$(Get-GrinSightPackageMark)-windows-x64-UNSIGNED.msix"
if (Test-Path -LiteralPath (Join-Path $out $file)) { throw "Output file already exists: $file" }
$stage = Join-Path $out ('msix-' + [Guid]::NewGuid().ToString('N'))
$pack = [IO.Directory]::CreateDirectory((Join-Path $stage 'pack')).FullName
$set = @{}
foreach ($part in $required + $optional) {
    $source = Join-Path $from $part
    if (!(Test-Path -LiteralPath $source -PathType Leaf)) {
        if ($part -in $optional) { continue }
        throw "Missing in the runtime: $part"
    }
    if ($sums[$part] -ne (Sha $source)) { throw "The runtime's own sum does not match: $part" }
    $to = Join-Path $pack $part
    $null = [IO.Directory]::CreateDirectory((Split-Path $to -Parent))
    [IO.File]::Copy($source, $to)
    $set[$part] = $sums[$part]
}
# installed.txt tells the program that the wallet is not kept beside it
foreach ($part in 'README.txt', 'installed.txt') {
    [IO.File]::Copy((Join-Path $extra $part), (Join-Path $pack $part))
    $set[$part] = Sha (Join-Path $pack $part)
}
$lines = $set.Keys | Sort-Object | ForEach-Object { '{0}  {1}' -f $set[$_], $_ }
[IO.File]::WriteAllText((Join-Path $pack 'SHA256SUMS.txt'), (($lines -join "`r`n") + "`r`n"), [Text.Encoding]::ASCII)

Add-Type -AssemblyName System.Drawing
$assets = [IO.Directory]::CreateDirectory((Join-Path $pack 'Assets')).FullName
$mark = [Drawing.Image]::FromFile((Join-Path $core 'dist-files\grinsight-icon-768.png'))
try {
    foreach ($picture in @(@('Store.png', 50), @('Square44.png', 44), @('Square44.targetsize-256_altform-unplated.png', 256), @('Square150.png', 150))) {
        $bitmap = [Drawing.Bitmap]::new($picture[1], $picture[1])
        $graphics = [Drawing.Graphics]::FromImage($bitmap)
        try {
            $graphics.InterpolationMode = 'HighQualityBicubic'
            $graphics.PixelOffsetMode = 'HighQuality'
            $graphics.DrawImage($mark, 0, 0, $picture[1], $picture[1])
            $bitmap.Save((Join-Path $assets $picture[0]), [Drawing.Imaging.ImageFormat]::Png)
        } finally { $graphics.Dispose(); $bitmap.Dispose() }
    }
} finally { $mark.Dispose() }

$manifest = [IO.File]::ReadAllText((Join-Path $core 'installer\msix\AppxManifest.xml'))
$values = @{ '@NAME@' = $Name; '@PUBLISHER@' = $Publisher; '@SHOWN@' = $PublisherDisplayName; '@VERSION@' = $packageVersion.windows }
foreach ($key in $values.Keys) { $manifest = $manifest.Replace($key, [Security.SecurityElement]::Escape($values[$key])) }
$read = [xml]$manifest
# without this Windows would keep the wallets inside the package and delete them with it
if ($read.Package.Properties.FileSystemWriteVirtualization -ne 'disabled' -or
    @($read.Package.Capabilities.Capability | Where-Object Name -eq 'unvirtualizedResources').Count -ne 1) {
    throw 'The package would keep the wallets in its own folder.'
}
[IO.File]::WriteAllText((Join-Path $pack 'AppxManifest.xml'), $manifest, [Text.UTF8Encoding]::new($false))

$msix = Join-Path $stage $file
$log = @(& $MakeAppx pack /d $pack /p $msix /h SHA256 /o 2>&1 | ForEach-Object { "$_" })
if ($LASTEXITCODE -ne 0) { $log | Select-Object -Last 15; throw 'makeappx failed.' }
# read the package back: every program in it is the one that was checked
$back = Join-Path $stage 'back'
$log = @(& $MakeAppx unpack /p $msix /d $back /o 2>&1 | ForEach-Object { "$_" })
if ($LASTEXITCODE -ne 0) { $log | Select-Object -Last 15; throw 'The package does not unpack.' }
foreach ($part in $set.Keys) {
    if ((Sha (Join-Path $back $part)) -ne $set[$part]) { throw "Another file in the package: $part" }
}
[IO.File]::Copy($msix, (Join-Path $out $file), $false)
Write-Output "BUILT_MSIX=$(Join-Path $out $file)"
Write-Output "IDENTITY=$Name $($packageVersion.windows) $Publisher"
Write-Output "SHA256=$(Sha (Join-Path $out $file))"
