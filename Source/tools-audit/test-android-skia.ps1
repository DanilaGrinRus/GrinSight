# Only the two pinned archives are needed, not the SDK or Cargo.
param([string]$CacheDirectory = $env:GRINSIGHT_ANDROID_SKIA_CACHE)
$ErrorActionPreference = 'Stop'
if (!$CacheDirectory) {
    . (Join-Path $PSScriptRoot '..\tools-release\tools-root.ps1')
    $CacheDirectory = Get-GrinSightTools 'android-skia'
}
$source = Split-Path -Parent $PSScriptRoot
$script = Join-Path $source 'stage-android-skia.ps1'
$work = Join-Path $env:TEMP ('skia-test-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $work
$stage = Join-Path $work 'android-skia'

function Assert-SkiaRejected([string]$InputRoot) {
    try { $null = & $script -CacheDirectory $InputRoot -StageDirectory $stage }
    catch {
        if ($_.Exception.Message -match 'checksum mismatch') { return }
        throw
    }
    throw 'Accepted altered Skia archive'
}

$first = & $script -CacheDirectory $CacheDirectory -StageDirectory $stage
$second = & $script -CacheDirectory $CacheDirectory -StageDirectory $stage
if ($first -cne $second -or $first -notmatch '^file://.+/\{tag\}/skia-binaries-\{key\}\.tar\.gz$') {
    throw 'Invalid or unstable Skia URL'
}
$copies = @(Get-ChildItem -LiteralPath $stage -File -Recurse)
if ($copies.Count -ne 2) { throw 'Expected exactly one staged copy per ABI' }
# Damage only private test files. Check the input even with a warm cache.
$copy = $copies | Where-Object Name -Match 'aarch64-linux-android'
$bad = Join-Path $work 'bad'
$version = New-Item -ItemType Directory -Path (Join-Path $bad $copy.Directory.Name)
[IO.File]::WriteAllText((Join-Path $version.FullName $copy.Name), 'damaged')
Assert-SkiaRejected $bad
[IO.File]::WriteAllText($copy.FullName, 'damaged')
Assert-SkiaRejected $CacheDirectory
Write-Output 'PASS stable Skia URL, input and staged integrity checks'
