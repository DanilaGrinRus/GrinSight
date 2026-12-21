# Keep the Android command line and both original cache keys.
param(
    [Parameter(Mandatory)][string]$CacheDirectory,
    [Parameter(Mandatory)][string]$StageDirectory
)
$ErrorActionPreference = 'Stop'
& (Join-Path $PSScriptRoot 'stage-skia.ps1') @PSBoundParameters -Target @('aarch64-linux-android','x86_64-linux-android')
