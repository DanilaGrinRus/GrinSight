# Git for Windows ships the same awk tool used by the Linux and macOS packagers.
function Get-GrinSightPackageVersion {
    $awk = (Get-Command awk.exe -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source)
    if (!$awk) {
        $git = (Get-Command git.exe -ErrorAction Stop).Source
        $awk = Join-Path (Split-Path (Split-Path $git -Parent) -Parent) 'usr\bin\awk.exe'
    }
    $json = & $awk -f (Join-Path $PSScriptRoot 'package-version.awk') (Join-Path $PSScriptRoot 'ui\app\src\lib.rs')
    if ($LASTEXITCODE -ne 0 -or !$json) { throw 'Expected a canonical APP_VERSION newer than 0.4.7A' }
    return ($json | ConvertFrom-Json)
}

# Without GRINSIGHT_RELEASE_SOURCE_TREE the host is built for the test board, whose key is
# public. The package says so in its file name and never carries the name of a release.
function Get-GrinSightPackageMark {
    if ($env:GRINSIGHT_RELEASE_SOURCE_TREE) { return '' }
    return '-testboard'
}
