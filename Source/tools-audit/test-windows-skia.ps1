# Exercise the Windows build inputs without compiling a crate.
param([string]$CacheDirectory = $env:GRINSIGHT_SKIA_CACHE)
$ErrorActionPreference = 'Stop'
if (!$CacheDirectory) {
    . (Join-Path $PSScriptRoot '..\tools-release\tools-root.ps1')
    $CacheDirectory = Get-GrinSightTools 'skia'
}
$source = Split-Path -Parent $PSScriptRoot
$stage = Join-Path $source 'stage-skia.ps1'
$work = Join-Path ([IO.Path]::GetTempPath()) ('skia-win-' + [guid]::NewGuid().ToString('N'))
$options = @{ CacheDirectory=$CacheDirectory; StageDirectory=$work; Target='x86_64-pc-windows-msvc' }

function Assert-SkiaRejected([string]$Reason) {
    try { $null = & $stage @options }
    catch {
        if ($_.Exception.Message -like "*$Reason*") { return }
        throw
    }
    throw "Expected Skia rejection: $Reason"
}

Assert-SkiaRejected 'static Windows CRT'
$options.DynamicWindowsCrt = $true
$previous = $env:CARGO_ENCODED_RUSTFLAGS
try {
    $env:CARGO_ENCODED_RUSTFLAGS = '-C' + [char]31 + 'target-feature=+crt-static'
    Assert-SkiaRejected 'static Windows CRT'
    $env:CARGO_ENCODED_RUSTFLAGS = '-C' + [char]31 + 'target-feature=-crt-static'
    $first = & $stage @options
    if ($first -cne (& $stage @options)) { throw 'Windows Skia cache key changed' }
    $copies = @(Get-ChildItem -LiteralPath $work -Recurse -File)
    if ($copies.Count -ne 1 -or $copies[0].Name -notlike '*-x86_64-pc-windows-msvc-*.tar.gz') {
        throw 'Expected the single Windows Skia archive'
    }
    $copy = $copies[0]
    $receipt = Join-Path $work 'SKIA-INPUTS.txt'
    $null = & $stage @options -Receipt $receipt
    $hash = (Get-FileHash -LiteralPath $copy.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    if ((Get-Content -LiteralPath $receipt -Raw).TrimEnd() -cne "$hash  $($copy.Directory.Name)/$($copy.Name)") {
        throw 'Skia receipt does not describe the staged file'
    }
    $bytes = [IO.File]::ReadAllBytes($copy.FullName)
    $bytes[0] = $bytes[0] -bxor 1
    [IO.File]::WriteAllBytes($copy.FullName, $bytes)
    Assert-SkiaRejected 'checksum mismatch'
    $options.CacheDirectory = $copy.Directory.Parent.FullName
    $options.StageDirectory = Join-Path $work 'other'
    Assert-SkiaRejected 'checksum mismatch'
} finally { $env:CARGO_ENCODED_RUSTFLAGS = $previous }
Write-Output 'PASS Windows Skia rejects static CRT, corrupt staged data and corrupt cache inputs'
