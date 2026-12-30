# GrinSight: fetches the official Tor Expert Bundle (the programs for Tor bridges: lyrebird and
# its kin, and Tor Browser's list of built-in bridges) and checks it before anything is used.
# THIS ONE DOWNLOADS: one archive and its list of checksums from https://dist.torproject.org,
# and, when gpg is on this computer, the Tor Browser developers' signing key from keys.openpgp.org.
#   powershell -ExecutionPolicy Bypass -File Source\get-tor-bridge-programs.ps1
# Nothing is run from the archive here. Result: <tools>\tor-expert-bundle\<version>\<platform>\, see tools-release\tools-root.ps1.
param(
    [string]$Version,
    [string]$Platform = 'windows-x86_64',
    [string]$Store,
    [string]$AndroidLyrebirdDirectory
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'tools-release\tools-root.ps1')
if (!$Store) { $Store = Get-GrinSightTools 'tor-expert-bundle' }
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
# Shared pins verified against the Tor Browser developers' signed checksums.
$pinned = (ConvertFrom-StringData (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'tools-release\tor-bundle.txt') -Raw -ErrorAction Stop))
if (-not $Version) { $Version = $pinned.version }
if ($Version -ne $pinned.version -or $pinned[$Platform] -notmatch '^[0-9a-f]{64}$') {
    throw "Unpinned Tor Expert Bundle $Platform-$Version"
}
# The key Tor Browser releases are signed with (torbrowser@torproject.org).
$signer = 'EF6E286DDA85EA2A4BA7DE684E2C6E8793298290'

$name = "tor-expert-bundle-$Platform-$Version.tar.gz"
$base = "https://dist.torproject.org/torbrowser/$Version"
$dir = Join-Path (Join-Path $Store $Version) $Platform
$archive = Join-Path $dir $name
$sums = Join-Path $dir 'sha256sums-signed-build.txt'
$out = Join-Path $dir 'files'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
function Say($text) { Write-Host $text }
function Fetch($url, $to) {
    if (Test-Path -LiteralPath $to) { Say "already here: $to"; return }
    Say "downloading $url"
    $part = "$to.part"
    Invoke-WebRequest -Uri $url -OutFile $part -UseBasicParsing
    Move-Item -LiteralPath $part -Destination $to -Force
}
Fetch "$base/$name" $archive
Fetch "$base/sha256sums-signed-build.txt" $sums
$size = (Get-Item -LiteralPath $archive).Length
$hash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash.ToLower()
Say "archive: $name  bytes: $size"
Say "sha256:  $hash"

# 1. the list of checksums published next to the archive names this very file
$line = Select-String -LiteralPath $sums -Pattern ([regex]::Escape($name) + '$') | Select-Object -First 1
if (-not $line) { Say "REFUSED: $name is not in the published list of checksums"; exit 2 }
$listed = ($line.Line -split '\s+')[0].ToLower()
if ($listed -ne $hash) { Say "REFUSED: the checksum differs from the published one ($listed)"; exit 2 }
Say "checksum: the same as in the published list"

# 2. require the checksum pinned for this platform and version
if ($pinned[$Platform] -ne $hash) { Say "REFUSED: the checksum differs from the pinned one"; exit 2 }
Say "pinned:   the same as in tor-bundle.txt"

# 3. the signature on the list, when gpg is here. Not having gpg is said, not hidden.
$gpg = $null
foreach ($c in @('gpg.exe', 'C:\Program Files\Git\usr\bin\gpg.exe', 'C:\Program Files (x86)\GnuPG\bin\gpg.exe')) {
    $found = Get-Command $c -ErrorAction SilentlyContinue
    if ($found) { $gpg = $found.Source; break }
}
$signature = 'not checked: no gpg on this computer'
if ($gpg) {
    try {
        $asc = "$sums.asc"
        Fetch "$base/sha256sums-signed-build.txt.asc" $asc
        $keyFile = Join-Path $dir 'tor-browser-developers.asc'
        Fetch "https://keys.openpgp.org/vks/v1/by-fingerprint/$signer" $keyFile
        $home2 = Join-Path $dir 'gnupg'
        New-Item -ItemType Directory -Force -Path $home2 | Out-Null
        # the gpg that comes with Git reads a folder only in its own spelling (/c/...)
        if ($gpg -like '*\Git\*' -and $home2 -match '^[A-Za-z]:\\') {
            $home2 = '/' + $home2.Substring(0, 1).ToLower() + $home2.Substring(2).Replace('\', '/')
        }
        # gpg writes its remarks to the error stream: they are not failures of this script
        $ErrorActionPreference = 'Continue'
        # --no-autostart: gpg starts no helper of its own (a helper left running keeps
        # this script's output open and whoever waits for it never sees it end)
        & $gpg --batch --quiet --no-autostart --homedir $home2 --import $keyFile 2>$null | Out-Null
        $status = & $gpg --batch --no-autostart --homedir $home2 --status-fd 1 --verify $asc $sums 2>$null
        $conf = Join-Path (Split-Path -Parent $gpg) 'gpgconf.exe'
        if (Test-Path -LiteralPath $conf) { & $conf --homedir $home2 --kill all 2>$null | Out-Null }
        $ErrorActionPreference = 'Stop'
        Say "gpg: $gpg"
        $valid = $status | Where-Object { $_ -match '^\[GNUPG:\] VALIDSIG ' } | Select-Object -First 1
        if ($valid -and ($valid -split ' ')[-1] -eq $signer) { $signature = "good, made with a key of $signer" }
        elseif ($valid) { $signature = 'NOT ACCEPTED: signed by another key' }
        elseif ($status | Where-Object { $_ -match '^\[GNUPG:\] BADSIG ' }) { $signature = 'NOT ACCEPTED: gpg says the signature is bad' }
        elseif ($status | Where-Object { $_ -match '^\[GNUPG:\] NO_PUBKEY ' }) { $signature = 'not checked: gpg did not take the key' }
        else { $signature = 'not checked: gpg gave no verdict (' + (@($status).Count) + ' lines)' }
    } catch {
        $signature = 'not checked: ' + $_.Exception.Message
    }
}
Say "signature of the list: $signature"
if ($signature -like 'NOT ACCEPTED*') { exit 2 }

if ($AndroidLyrebirdDirectory) {
    if ($Platform -notin 'android-aarch64','android-x86_64' -or !$pinned.ContainsKey($Platform)) {
        throw 'Android packaging requires a pinned Tor archive for this ABI.'
    }
    # Keep the archive read-locked from its digest check through extraction.
    $stream = [IO.File]::Open($archive, 'Open', 'Read', 'Read')
    try {
        if ((Get-FileHash -InputStream $stream -Algorithm SHA256).Hash -ne $pinned[$Platform]) {
            throw 'Tor archive changed before Android packaging.'
        }
        $fresh = (New-Item -ItemType Directory -Path $AndroidLyrebirdDirectory -ErrorAction Stop).FullName
        $member = 'tor/pluggable_transports/lyrebird'
        & "$env:SystemRoot\System32\tar.exe" -xzf $archive -C $fresh $member 'docs/lyrebird.txt'
        if ($LASTEXITCODE) { throw 'Could not extract the Android Lyrebird member.' }
        $binary = Join-Path $fresh $member
        Write-Output ('LYREBIRD_SHA256=' + (Get-FileHash -LiteralPath $binary -Algorithm SHA256).Hash)
    } finally { $stream.Dispose() }
    exit 0
}

# unpack (Windows' own tar), into a fresh folder
if (Test-Path -LiteralPath $out) {
    Say "already unpacked: $out"
} else {
    $fresh = "$out.part"
    if (Test-Path -LiteralPath $fresh) { Remove-Item -LiteralPath $fresh -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $fresh | Out-Null
    & "$env:SystemRoot\System32\tar.exe" -xzf $archive -C $fresh
    if ($LASTEXITCODE -ne 0) { Say "REFUSED: the archive did not unpack"; exit 2 }
    Move-Item -LiteralPath $fresh -Destination $out
}
Say "files:"
Get-ChildItem -LiteralPath $out -Recurse -File | ForEach-Object { Say ("  {0,10}  {1}" -f $_.Length, $_.FullName.Substring($out.Length + 1)) }
Say "done: $out"
exit 0
