# Sign the exact bytes of a checked release manifest on the owner's offline computer.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ReleaseDirectory,
    [Parameter(Mandatory)][ValidatePattern('\A[0-9]+\.[0-9]+\.[0-9]+[A-Z]?\z')][string]$ReleaseVersion,
    [Parameter(Mandatory)][ValidatePattern('\A(?:[0-9a-f]{40}|[0-9a-f]{64})\z')][string]$ExpectedSourceTree,
    [ValidatePattern('\A(?:[0-9a-f]{40}|[0-9a-f]{64})\z')][string]$ExpectedMacSourceTree,
    [Parameter(Mandatory)][string]$PrivateKey,
    [Parameter(Mandatory)][string]$PublicKeyDer,
    [string]$OpenSsl = 'openssl',
    # The Mac package of this version comes out in a release of its own.
    [switch]$WithoutMac,
    # One package for both processors, in place of the one for Apple silicon.
    [switch]$UniversalMac
)

$ErrorActionPreference = 'Stop'
$release = Get-Item -LiteralPath $ReleaseDirectory
if (-not $release.PSIsContainer) { throw 'ReleaseDirectory must be a directory.' }
$manifestPath = Join-Path $release.FullName 'SHA256SUMS.txt'
$signaturePath = Join-Path $release.FullName 'SHA256SUMS.txt.sig'
if (Test-Path -LiteralPath $signaturePath) { throw 'A release signature already exists.' }

$manifest = [IO.BinaryReader]::new([IO.File]::OpenRead($manifestPath))
try { $bytes = $manifest.ReadBytes(65537) } finally { $manifest.Dispose() }
if ($bytes.Length -eq 0 -or $bytes.Length -gt 65536) { throw 'Unexpected release manifest size.' }
$content = [Text.Encoding]::ASCII.GetString($bytes) -creplace '\r?\n\z', ''
$names = [Collections.Generic.HashSet[string]]::new([StringComparer]::OrdinalIgnoreCase)
$required = [Collections.Generic.Dictionary[string,string]]::new([StringComparer]::Ordinal)
$prefix = "GrinSight-$ReleaseVersion"
$required.Add("$prefix-windows-x64-setup.exe", 'windows-x64')
$required.Add("$prefix-windows-x64-portable.exe", 'windows-x64')
$required.Add("$prefix-linux-x86_64.tar.gz", 'linux-x86_64')
$required.Add("$prefix-linux-amd64.deb", 'linux-x86_64')
$required.Add("$prefix-linux-x86_64.rpm", 'linux-x86_64')
$required.Add("$prefix-android-arm64.apk", 'android-arm64')
$numericVersion = [Version]($ReleaseVersion -creplace '[A-Z]$', '')
if ($numericVersion -ge [Version]'0.5.6') {
    foreach ($suffix in 'amd64.deb','x86_64.rpm','x86_64.tar.gz') {
        $required.Add("$prefix-linux-compat-$suffix", 'linux-x86_64')
    }
    $required.Add('PKGBUILD.compat', 'linux-x86_64')
    $required.Add('PKGBUILD', 'linux-x86_64')
}
$macTarget = if ($numericVersion -gt [Version]'0.5.0' -or
    ($numericVersion -eq [Version]'0.5.0' -and $ReleaseVersion -cne '0.5.0')) { 'macos-arm64' } else { 'macos-universal' }
if ($UniversalMac) { $macTarget = 'macos-universal' }
if (!$WithoutMac) { $required.Add("$prefix-$macTarget.dmg", $macTarget) }
foreach ($line in ($content -split '\r?\n')) {
    if ($line -cnotmatch '\A([A-Fa-f0-9]{64}) [ *]([A-Za-z0-9_\-][A-Za-z0-9_.\-]{0,159})\z') {
        throw 'Malformed SHA256SUMS.txt entry.'
    }
    $sum = $Matches[1]
    $name = $Matches[2]
    if ($name.EndsWith('.') -or -not $names.Add($name)) { throw 'Ambiguous SHA256SUMS.txt entry.' }
    $asset = Get-Item -LiteralPath (Join-Path $release.FullName $name)
    if ($asset.Name -cne $name -or $asset.PSIsContainer -or $asset.Length -eq 0 -or
        ($asset.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a nonempty regular release file: $name"
    }
    if ((Get-FileHash -LiteralPath $asset.FullName -Algorithm SHA256).Hash -ine $sum) {
        throw "Release file SHA-256 differs: $name"
    }
    if ($WithoutMac -and $name.EndsWith('.dmg')) { throw "A release without a Mac package lists one: $name" }
    if ($required.ContainsKey($name)) {
        $target = $required[$name]
        [void]$required.Remove($name)
    } elseif ($name -ceq "$prefix-android-x86_64.apk") {
        $target = 'android-x86_64'
    } elseif ($name -ceq "$prefix-macos-x64.dmg" -and $macTarget -eq 'macos-arm64') {
        # a Mac with an Intel processor: a package of its own, not in every release
        $target = 'macos-x64'
    } elseif ($name -ceq 'PKGBUILD') {
        $target = 'linux-x86_64'
    } else {
        $target = 'source'
    }
    $tree = $ExpectedSourceTree
    if ($target -in $macTarget, 'macos-x64' -and $ExpectedMacSourceTree) { $tree = $ExpectedMacSourceTree }
    $record = Get-Item -LiteralPath (Join-Path $release.FullName "$name.build.txt")
    if ($record.Name -cne "$name.build.txt" -or $record.PSIsContainer -or $record.Length -gt 512 -or
        ($record.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a small regular build record for $name"
    }
    $recordFile = [IO.BinaryReader]::new([IO.File]::OpenRead($record.FullName))
    try { $recordBytes = $recordFile.ReadBytes(513) } finally { $recordFile.Dispose() }
    $lines = ([Text.Encoding]::ASCII.GetString($recordBytes) -creplace '\r?\n\z', '') -split '\r?\n'
    if ($recordBytes.Length -gt 512 -or $lines.Length -ne 5 -or $lines[0] -cne 'grinsight-build-v1' -or
        $lines[1] -cne $tree -or $lines[2] -cne $ReleaseVersion -or
        $lines[3] -cne $target -or $lines[4] -cne ($sum.ToLowerInvariant() + "  $name")) {
        throw "Build record does not match the reviewed source, platform or bytes: $name"
    }
}
if ($required.Count) { throw "Missing required release files: $($required.Keys -join ', ')" }

$private = Get-Item -LiteralPath $PrivateKey
$public = Get-Item -LiteralPath $PublicKeyDer
$releasePrefix = $release.FullName.TrimEnd([IO.Path]::DirectorySeparatorChar) + [IO.Path]::DirectorySeparatorChar
if ($private.PSIsContainer -or ($private.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
    $private.FullName.StartsWith($releasePrefix, [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Keep the private key file outside the release directory.'
}
if ($public.PSIsContainer -or $public.Length -ne 44 -or
    ($public.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Expected an Ed25519 public key in DER form.'
}
$publicHex = [BitConverter]::ToString([IO.File]::ReadAllBytes($public.FullName)).Replace('-', '')
if ($publicHex -cnotmatch '^302A300506032B6570032100[A-F0-9]{64}$') {
    throw 'Expected an Ed25519 public key in DER form.'
}
$opensslPath = (Get-Command -Name $OpenSsl -CommandType Application | Select-Object -First 1).Source

# Sign a snapshot of the bytes just checked. Publish the signature only when
# it verifies against the supplied public key and the manifest is unchanged.
$stage = Join-Path $release.FullName ('.sign-sums-' + [Guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $stage
$snapshot = Join-Path $stage 'SHA256SUMS.txt'
$draft = Join-Path $stage 'SHA256SUMS.txt.sig'
try {
    [IO.File]::WriteAllBytes($snapshot, $bytes)
    & $opensslPath pkeyutl -sign -rawin -inkey $private.FullName -in $snapshot -out $draft
    if ($LASTEXITCODE -ne 0 -or (Get-Item -LiteralPath $draft).Length -ne 64) { throw 'OpenSSL did not produce an Ed25519 signature.' }
    & $opensslPath pkeyutl -verify -rawin -pubin -keyform DER -inkey $public.FullName -in $snapshot -sigfile $draft
    if ($LASTEXITCODE -ne 0) { throw 'The signature does not match the supplied public key.' }
    if ((Get-FileHash -LiteralPath $snapshot).Hash -cne (Get-FileHash -LiteralPath $manifestPath).Hash) {
        throw 'SHA256SUMS.txt changed while signing.'
    }
    [IO.File]::Move($draft, $signaturePath)
    Write-Output $signaturePath
} finally {
    [IO.File]::Delete($draft)
    [IO.File]::Delete($snapshot)
    [IO.Directory]::Delete($stage)
}
