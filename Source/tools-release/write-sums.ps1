# Prepare the release manifest from an explicit list of flat release filenames.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ReleaseDirectory,
    [Parameter(Mandatory)][string[]]$AssetName
)

$ErrorActionPreference = 'Stop'
$release = Get-Item -LiteralPath $ReleaseDirectory
if (-not $release.PSIsContainer) { throw 'ReleaseDirectory must be a directory.' }
$manifest = Join-Path $release.FullName 'SHA256SUMS.txt'
$signature = Join-Path $release.FullName 'SHA256SUMS.txt.sig'
if ((Test-Path -LiteralPath $manifest) -or (Test-Path -LiteralPath $signature)) {
    throw 'Use a new folder for a new release manifest.'
}

$names = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
$sorted = [string[]]@($AssetName)
[Array]::Sort($sorted, [StringComparer]::Ordinal)
$lines = foreach ($name in $sorted) {
    if ($name -cnotmatch '\A[A-Za-z0-9_\-][A-Za-z0-9_.\-]{0,159}\z' -or $name.EndsWith('.') -or
        $name -in ('SHA256SUMS.txt', 'SHA256SUMS.txt.sig') -or -not $names.Add($name)) {
        throw 'Invalid or duplicate release filename.'
    }
    $asset = Get-Item -LiteralPath (Join-Path $release.FullName $name)
    if ($asset.Name -cne $name -or $asset.PSIsContainer -or $asset.Length -eq 0 -or
        ($asset.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a nonempty regular release file: $name"
    }
    '{0}  {1}' -f (Get-FileHash -LiteralPath $asset.FullName -Algorithm SHA256).Hash.ToLowerInvariant(), $name
}

$content = ($lines -join "`n") + "`n"
if ($content.Length -gt 65536) { throw 'Release manifest exceeds its size limit.' }
$draft = Join-Path $release.FullName ('.sha256sums-' + [Guid]::NewGuid().ToString('N'))
$stream = [IO.File]::Open($draft, [IO.FileMode]::CreateNew)
try {
    try {
        $bytes = [Text.Encoding]::ASCII.GetBytes($content)
        $stream.Write($bytes, 0, $bytes.Length)
    } finally { $stream.Dispose() }
    [IO.File]::Move($draft, $manifest)
} finally { [IO.File]::Delete($draft) }
