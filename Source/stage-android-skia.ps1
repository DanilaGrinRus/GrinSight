# Inputs verified during the offline Android audit. Upgrade both pins together
# with skia-bindings in the UI lockfile.
param(
    [Parameter(Mandatory)][string]$CacheDirectory,
    [Parameter(Mandatory)][string]$StageDirectory
)
$ErrorActionPreference = 'Stop'
$tag = '0.157.0'
$digest = [ordered]@{
    'aarch64-linux-android' = 'F86E79E3AC9763DB5CCEFC376A426BC57BA12780F40B7C754F93A72EAD3E9B89'
    'x86_64-linux-android' = 'CD3B7ED413DBAE1A3ACCBFED264F4D9594A5D18282BD7BF98F49CACC248DB93B'
}
$inputDirectory = Join-Path $CacheDirectory $tag
function Get-SkiaDirectory([string]$Path) {
    $dir = [IO.Directory]::CreateDirectory($Path)
    if ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Unexpected Skia link: $Path" }
    return $dir.FullName
}
function Assert-SkiaArchive([string]$Path, [string]$Expected) {
    $file = Get-Item -LiteralPath $Path -Force
    if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Unexpected Skia file: $Path"
    }
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -cne $Expected) {
        throw "Skia archive checksum mismatch: $Path"
    }
}
# A new pair of pins gets a new URL. The short directory name is only a cache
# key. Both the input and the copy used by Cargo must pass the full check.
$parent = Get-SkiaDirectory $StageDirectory
$pins = ($digest.Values | ForEach-Object { $_.Substring(0, 16) }) -join '-'
$root = Get-SkiaDirectory (Join-Path $parent "$tag-$pins")
$stage = Get-SkiaDirectory (Join-Path $root $tag)
foreach ($triple in $digest.Keys) {
    $name = "skia-binaries-30669978c3f39a73e8a7-$triple-ganesh-gl-jpegd-jpege-pdf-vulkan.tar.gz"
    $inputFile = Join-Path $inputDirectory $name
    if (!(Test-Path -LiteralPath $inputFile -PathType Leaf)) {
        throw "Missing pinned Skia archive: $name"
    }
    $outputFile = Join-Path $stage $name
    Assert-SkiaArchive $inputFile $digest[$triple]
    if (!(Test-Path -LiteralPath $outputFile)) {
        # Publish only a complete, verified file. Never overwrite a shared entry.
        $tmp = Join-Path $stage ([guid]::NewGuid().ToString('N') + '.tmp')
        [IO.File]::Copy($inputFile, $tmp, $false)
        Assert-SkiaArchive $tmp $digest[$triple]
        [IO.File]::Move($tmp, $outputFile)
    }
    Assert-SkiaArchive $outputFile $digest[$triple]
}
return ('file://' + $root.Replace('\', '/') + '/{tag}/skia-binaries-{key}.tar.gz')
