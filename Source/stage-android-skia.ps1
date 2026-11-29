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
$root = (New-Item -ItemType Directory -Path $StageDirectory).FullName
$stage = (New-Item -ItemType Directory -Path (Join-Path $root $tag)).FullName
foreach ($triple in $digest.Keys) {
    $name = "skia-binaries-30669978c3f39a73e8a7-$triple-ganesh-gl-jpegd-jpege-pdf-vulkan.tar.gz"
    $inputFile = Join-Path $inputDirectory $name
    if (!(Test-Path -LiteralPath $inputFile -PathType Leaf)) {
        throw "Missing pinned Skia archive: $name"
    }
    $outputFile = Join-Path $stage $name
    Copy-Item -LiteralPath $inputFile -Destination $outputFile
    if ((Get-FileHash -LiteralPath $outputFile -Algorithm SHA256).Hash -cne $digest[$triple]) {
        throw "Skia archive checksum mismatch: $name"
    }
}
return ('file://' + $root.Replace('\', '/') + '/{tag}/skia-binaries-{key}.tar.gz')
