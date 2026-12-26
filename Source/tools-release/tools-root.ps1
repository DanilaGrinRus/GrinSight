# Where the SDKs and the checked archives live: GRINSIGHT_TOOLS, or .toolchain beside Source.
function Get-GrinSightTools([string]$Name) {
    $root = $env:GRINSIGHT_TOOLS
    if (!$root) { $root = Join-Path (Split-Path -Parent (Split-Path -Parent $PSScriptRoot)) '.toolchain' }
    return Join-Path $root $Name
}
