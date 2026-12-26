. (Join-Path $PSScriptRoot 'tools-root.ps1')
# Cargo's --offline flag does not control skia-bindings' own downloader.
function Set-GrinSightWindowsSkia([string]$StageDirectory, [string]$Receipt) {
    $cache = $env:GRINSIGHT_SKIA_CACHE
    if (!$cache) { $cache = Get-GrinSightTools 'skia' }
    $url = & "$PSScriptRoot\..\stage-skia.ps1" -CacheDirectory $cache -StageDirectory $StageDirectory -Target 'x86_64-pc-windows-msvc' -DynamicWindowsCrt -Receipt $Receipt
    if ($url -notlike 'file://*/{tag}/skia-binaries-{key}.tar.gz') { throw 'No local Windows Skia URL.' }
    $saved = @{}
    foreach ($key in 'SKIA_BINARIES_URL','SKIA_SOURCE_DIR','SKIA_LIBRARY_SEARCH_PATH','SKIA_DEBUG',
                     'SKIA_USE_SYSTEM_LIBRARIES','SKIA_BUILD_DEFINES','SKIA_GN_ARGS',
                     'FORCE_SKIA_BUILD','FORCE_SKIA_BINARIES_DOWNLOAD','DOCS_RS') {
        $saved[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
        [Environment]::SetEnvironmentVariable($key, $null, 'Process')
    }
    $env:SKIA_BINARIES_URL = $url
    return $saved
}

function Restore-GrinSightWindowsSkia($Saved) {
    if ($null -eq $Saved) { return }
    foreach ($key in $Saved.Keys) {
        [Environment]::SetEnvironmentVariable($key, $Saved[$key], 'Process')
    }
}
