# Wrap the published Windows portable ZIP without rebuilding the wallet.
# -Release: the folder that holds the ZIP and its SHA256SUMS.txt (the stable 0.4.3 stays in 'releases').
# -Mark: the mark the packager put in the ZIP's name (Get-GrinSightPackageMark); none for a published ZIP.
param([ValidatePattern('^\d+\.\d+\.\d+[A-Z]?$')][string]$Version, [ValidatePattern('^[\w.-]{1,40}$')][string]$Release,
      [ValidatePattern('^(-testboard)?$')][string]$Mark = '')
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'package-version.ps1')
. (Join-Path $PSScriptRoot 'tools-release\windows-crt.ps1')
$packageVersion = Get-GrinSightPackageVersion
if (!$Version) { $Version = $packageVersion.display }
if ($Version -cne $packageVersion.display) { throw 'Requested package version differs from the UI version' }
if (!$Release) { $Release = "releases-$Version" }
$project = Split-Path $PSScriptRoot -Parent
$releaseDir = Join-Path $project $Release
$baseName = "GrinSight-$Version$Mark-windows-x64-portable"
$source = Join-Path $releaseDir "$baseName.zip"
$zipHash = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash.ToLowerInvariant()
$pin = @(Get-Content -LiteralPath (Join-Path $releaseDir 'SHA256SUMS.txt') |
    Where-Object { $_ -match ('^[0-9a-fA-F]{64}\s+\*?' + [regex]::Escape("$baseName.zip") + '$') })
if ($pin.Count -ne 1 -or $pin[0].Substring(0,64) -ne $zipHash) { throw 'Published ZIP checksum mismatch.' }
$dist = Join-Path (Split-Path $project -Parent) 'dist'
$out = Join-Path $dist ('onefile-' + [Guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($out)
$catalog = Join-Path $out 'runtime.catalog'
$lines = [Collections.Generic.List[string]]::new()
$lines.Add($zipHash)
$crtPins = Get-GrinSightCrtPins
$skiaLicenseHash = (Get-FileHash -LiteralPath (Join-Path $PSScriptRoot 'dist-files\SKIA-LICENSE.txt') -Algorithm SHA256).Hash
$required = @('GrinSight.exe','README.txt','LICENSE-GPL-3.0.txt','SHA256SUMS.txt',
    'FONT-LICENSES.txt','SKIA-LICENSE.txt',
    'bin\grinsight-chain.exe','bin\grinsight-mailbox.exe','bin\grinsight-host.exe') + @($crtPins.Keys)
$allowed = $required + @('bin\grinsight-onion.exe','bin\grinsight-board.exe','bin\grinsight-exchange.exe',
    'bin\lyrebird.exe','LICENSE-lyrebird.txt')
$seen = @{}
$root = $null
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [IO.Compression.ZipFile]::OpenRead($source)
try {
    foreach ($entry in $archive.Entries) {
        $path = $entry.FullName.Replace('/','\')
        if ($path -notmatch '^([\w.-]+)\\(.+)$') { throw 'Invalid path in portable ZIP.' }
        $prefix = $Matches[1]
        $relative = $Matches[2]
        if (-not $root) { $root = $prefix }
        if ($prefix -cne $root -or !$allowed.Contains($relative) -or $seen.ContainsKey($relative)) {
            throw 'Unexpected or duplicate file in portable ZIP.'
        }
        # Reject a Windows reparse point or Unix symlink before reading the entry.
        if (($entry.ExternalAttributes -band 0x400) -or (($entry.ExternalAttributes -shr 16 -band 0xf000) -eq 0xa000)) {
            throw "Link in portable ZIP: $relative"
        }
        $seen[$relative] = $true
        $stream = $entry.Open()
        $sha = [Security.Cryptography.SHA256]::Create()
        try { $hash = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-','').ToLowerInvariant() }
        finally { $stream.Dispose(); $sha.Dispose() }
        # A matching ZIP checksum alone does not establish the version of the bundled CRT.
        if ($crtPins.Contains($relative) -and $hash -ne $crtPins[$relative]) {
            throw "CRT checksum mismatch in portable ZIP: $relative"
        }
        if ($relative -ceq 'SKIA-LICENSE.txt' -and $hash -ne $skiaLicenseHash) {
            throw 'Skia license mismatch in portable ZIP.'
        }
        $lines.Add((@($relative,$hash,$entry.Length,$entry.FullName) -join [char]9))
    }
} finally { $archive.Dispose() }
foreach ($file in $required) { if (-not $seen.ContainsKey($file)) { throw "Missing package file: $file" } }
[IO.File]::WriteAllLines($catalog,$lines,[Text.UTF8Encoding]::new($false))
$info = Join-Path $out 'AssemblyInfo.cs'
[IO.File]::WriteAllLines($info,@('using System.Reflection;',
    '[assembly: AssemblyTitle("GrinSight Portable")]','[assembly: AssemblyProduct("GrinSight")]',
    "[assembly: AssemblyInformationalVersion(`"$Version`")]",
    "[assembly: AssemblyFileVersion(`"$($packageVersion.windows)`")]","[assembly: AssemblyVersion(`"$($packageVersion.windows)`")]"))
$exe = Join-Path $out "$baseName.exe"
$compiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$icon = Join-Path $PSScriptRoot 'installer\grinsight.ico'
$launcher = Join-Path $PSScriptRoot 'installer\PortableLauncher.cs'
& $compiler /nologo /target:winexe /platform:x64 /optimize+ /reference:System.IO.Compression.dll /reference:System.Windows.Forms.dll "/win32icon:$icon" "/resource:$source,runtime.zip" "/resource:$catalog,runtime.catalog" "/out:$exe" $launcher $info
if ($LASTEXITCODE -ne 0) { throw 'Portable launcher compilation failed.' }
Write-Output "ONEFILE=$exe"
