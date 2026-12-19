# GrinSight: fetches the official Tor Expert Bundle (the programs for Tor bridges: lyrebird and
# its kin, and Tor Browser's list of built-in bridges) and checks it before anything is used.
# THIS ONE DOWNLOADS: one archive and its list of checksums from https://dist.torproject.org,
# and, when gpg is on this computer, the Tor Browser developers' signing key from keys.openpgp.org.
#   powershell -ExecutionPolicy Bypass -File C:\DHW\GrinFlySight\core-v0.2\get-tor-bridge-programs.ps1
# Nothing is run from the archive here. Result: C:\DHW\dist\tor-expert-bundle\<version>\<platform>\
param(
    [string]$Version = '16.0.4',
    [string]$Platform = 'windows-x86_64',
    [string]$Store = 'C:\DHW\dist\tor-expert-bundle',
    [string]$AndroidLyrebirdDirectory
)
$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
# SHA-256 of the archives this project was built with. An archive that differs is refused.
$pinned = @{
    'windows-x86_64-16.0.4'  = 'a604c095282582fb7a466a47c945715f0ea148cbe8bbfe71a070970c702dbbd9'
    'linux-x86_64-16.0.4'    = 'a5ac5838df392c793e98170ff86b4de01d85e9ac11a6471e5c8b6b60c83fc6c7'
    'linux-aarch64-16.0.4'   = 'e0d3c391e5e94a9052e2a88c3d37548923b6f4a1b6011645d399a0ee7932ce98'
    'macos-aarch64-16.0.4'   = 'cad68d130daeaa24a10a6dd3c42174f5c20cbc0a91e84a9e0a88422fafebf0c8'
    'macos-x86_64-16.0.4'    = 'ef8d2b4e251b4649816caccac4b1006c0b44aa1d61ee7f08f3e10bb7724a6fd0'
    'android-aarch64-16.0.4' = 'b2f633359e1484912cd4edf5ea1290aebb0a9f3f1993f4efcf73cb8fe3e9b9b0'
    'android-armv7-16.0.4'   = 'b4790014395aa1c0c05a01961069bc71b54a3ba6b50684cf4d78d3327d0a753f'
    'android-x86_64-16.0.4'  = '012130ae0cdc85ac53447e2b0b27741622a3472406e831ffebf4f4deab0b7e46'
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

# 2. the checksum this project pinned, once there is one
$key = "$Platform-$Version"
if ($pinned.ContainsKey($key)) {
    if ($pinned[$key] -ne $hash) { Say "REFUSED: the checksum differs from the pinned one"; exit 2 }
    Say "pinned:   the same as pinned in this script"
} else {
    Say "pinned:   nothing pinned yet for $key"
}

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
    if ($Platform -notin 'android-aarch64','android-x86_64' -or !$pinned.ContainsKey($key)) {
        throw 'Android packaging requires a pinned Tor archive for this ABI.'
    }
    # Keep the archive read-locked from its digest check through extraction.
    $stream = [IO.File]::Open($archive, 'Open', 'Read', 'Read')
    try {
        if ((Get-FileHash -InputStream $stream -Algorithm SHA256).Hash -ne $pinned[$key]) {
            throw 'Tor archive changed before Android packaging.'
        }
        $fresh = (New-Item -ItemType Directory -Path $AndroidLyrebirdDirectory -ErrorAction Stop).FullName
        $member = 'tor/pluggable_transports/lyrebird'
        & "$env:SystemRoot\System32\tar.exe" -xzf $archive -C $fresh $member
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
