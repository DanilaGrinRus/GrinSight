# Stage only pinned inputs. The returned URL is consumed by skia-bindings,
# which reads file:// itself, independently of Cargo's offline mode.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$CacheDirectory,
    [Parameter(Mandatory)][string]$StageDirectory,
    [Parameter(Mandatory)][string[]]$Target,
    [string]$Receipt,
    [switch]$DynamicWindowsCrt
)
$ErrorActionPreference = 'Stop'
$spec = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'skia-pins.json') -Encoding UTF8 -Raw | ConvertFrom-Json
$tag = $spec.tag
if ($tag -cnotmatch '^\d+\.\d+\.\d+$') { throw 'Invalid Skia version' }

function Get-SkiaDirectory([string]$Path, [switch]$Create) {
    $dir = [IO.DirectoryInfo]::new([IO.Path]::GetFullPath($Path))
    for ($p = $dir; $null -ne $p; $p = $p.Parent) {
        if ($p.Exists -and ($p.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Unexpected Skia link: $($p.FullName)"
        }
    }
    if ($Create) { $dir.Create() }
    if (![IO.Directory]::Exists($dir.FullName)) { throw "Missing Skia directory: $Path" }
    return $dir.FullName
}
function Assert-SkiaArchive([string]$Path, $Pin) {
    $f = Get-Item -LiteralPath $Path -Force
    if ($f.PSIsContainer -or ($f.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Unexpected Skia file: $Path"
    }
    if ($f.Length -ne $Pin.size -or (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ine $Pin.sha256) {
        throw "Skia archive checksum mismatch: $Path"
    }
}

# The published Windows archive links /MD. Never offer it as a /MT input.
if ($Target -contains 'x86_64-pc-windows-msvc') {
    $flags = "$env:RUSTFLAGS $env:CARGO_ENCODED_RUSTFLAGS $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS"
    if (!$DynamicWindowsCrt -or $flags -match '\+crt-static') {
        throw 'No pinned Skia archive for static Windows CRT'
    }
}
$inputDirectory = Get-SkiaDirectory (Join-Path $CacheDirectory $tag)
$pins = foreach ($triple in $Target) {
    if ($triple -cnotin $spec.archives.PSObject.Properties.Name) { throw "Unknown Skia target: $triple" }
    $pin = $spec.archives.$triple
    if ($pin.name -cnotmatch "^skia-binaries-[0-9a-f]{20}-$triple-[a-z0-9-]+\.tar\.gz$" -or
        $pin.sha256 -cnotmatch '^[0-9a-f]{64}$' -or $pin.size -le 0) { throw "Invalid Skia pin: $triple" }
    Assert-SkiaArchive (Join-Path $inputDirectory $pin.name) $pin
    $pin
}
# Keep Android's cache key stable. Always verify full hashes, including on reuse.
$id = ($pins | ForEach-Object { $_.sha256.Substring(0, 16).ToUpperInvariant() }) -join '-'
$parent = Get-SkiaDirectory $StageDirectory -Create
$root = Get-SkiaDirectory (Join-Path $parent "$tag-$id") -Create
$stage = Get-SkiaDirectory (Join-Path $root $tag) -Create
foreach ($pin in $pins) {
    $out = Join-Path $stage $pin.name
    if (!(Test-Path -LiteralPath $out)) {
        $tmp = Join-Path $stage ([guid]::NewGuid().ToString('N') + '.tmp')
        [IO.File]::Copy((Join-Path $inputDirectory $pin.name), $tmp, $false)
        Assert-SkiaArchive $tmp $pin
        [IO.File]::Move($tmp, $out)
    }
    Assert-SkiaArchive $out $pin
}
if ($Receipt) {
    $lines = @($pins | ForEach-Object { "$($_.sha256)  $tag/$($_.name)" })
    $stream = [IO.File]::Open($Receipt, 'CreateNew', 'Write', 'None')
    try {
        $bytes = [Text.Encoding]::ASCII.GetBytes(($lines -join "`n") + "`n")
        $stream.Write($bytes, 0, $bytes.Length)
    } finally { $stream.Dispose() }
}
return ('file://' + $root.Replace('\', '/') + '/{tag}/skia-binaries-{key}.tar.gz')
