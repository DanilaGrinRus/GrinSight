param(
    [Parameter(Mandatory)][string]$Binary,
    [Parameter(Mandatory)][string]$Output
)

$ErrorActionPreference = 'Stop'
$binaryPath = (Resolve-Path -LiteralPath $Binary).Path
$area = [IO.Path]::GetFullPath($Output)
if (Test-Path -LiteralPath $area) {
    throw 'The Mainnet measurement needs a new, empty output directory.'
}
$profile = Join-Path $area 'empty-chain'
$isolated = Join-Path $area 'isolated'
New-Item -ItemType Directory -Path $profile | Out-Null
New-Item -ItemType File -Path (Join-Path $profile 'genesis-main-v1.intent') | Out-Null
foreach ($leaf in @('tmp', 'local', 'roaming')) {
    New-Item -ItemType Directory -Path (Join-Path $isolated $leaf) | Out-Null
}
$env:TMP = Join-Path $isolated 'tmp'
$env:TEMP = $env:TMP
$env:LOCALAPPDATA = Join-Path $isolated 'local'
$env:APPDATA = Join-Path $isolated 'roaming'
# Exercise the product default regardless of any user's diagnostic override.
$env:GRINSIGHT_GENESIS_PREFETCH_PEERS = '4'
$out = Join-Path $area 'chain.log'
$err = Join-Path $area 'chain-errors.log'
$metrics = Join-Path $area 'metrics.jsonl'
$checksum = (Get-FileHash -LiteralPath $binaryPath -Algorithm SHA256).Hash
Set-Content -LiteralPath (Join-Path $area 'binary-sha256.txt') -Value $checksum -Encoding utf8

$watch = [Diagnostics.Stopwatch]::StartNew()
$options = @{
    ArgumentList = @('blocks', '--network', 'main', '--data', ('"' + $profile + '"'), '--seconds', '9000', '--steady', '1600', '--traffic', 'on')
    WindowStyle = 'Hidden'
    PassThru = $true
    RedirectStandardOutput = $out
    RedirectStandardError = $err
}
$process = Start-Process -FilePath $binaryPath @options
$stage = 'process_exit'
try {
    do {
        $process.Refresh()
        $files = @(Get-ChildItem -Force -File -Recurse -LiteralPath $profile -ErrorAction SilentlyContinue)
        $compact = @($files | Where-Object Name -eq 'autonomous-compact-v1.bin').Count -gt 0
        $receipt = Join-Path $profile 'genesis-transfer-status-v1'
        $transfer = $null
        if (Test-Path -LiteralPath $receipt) {
            try { $transfer = (Get-Content -LiteralPath $receipt -Raw | ConvertFrom-Json).state }
            catch { $transfer = $null }
        }
        $blocks = Select-String -Quiet -SimpleMatch 'blocks:' -LiteralPath $out
        $wire = Get-Content -LiteralPath $out -Tail 40 |
            Where-Object { $_ -like 'traffic: *' } | Select-Object -Last 1
        $staged = [long]0
        if ($wire -match ' staged=(\d+)$') { $staged = [long]$Matches[1] }
        $visibleSpool = [long](($files | Where-Object { $_.Directory.Name -eq 'autonomous-prefetch' } |
            Measure-Object -Property Length -Sum).Sum)
        $visibleTotal = [long](($files | Measure-Object -Property Length -Sum).Sum)
        $sample = [ordered]@{
            seconds = [math]::Round($watch.Elapsed.TotalSeconds, 3)
            cpu_s = $process.CPU
            working_set = $process.WorkingSet64
            peak_working_set = $process.PeakWorkingSet64
            disk_bytes = $visibleTotal - $visibleSpool + [Math]::Max($visibleSpool, $staged)
            disk_visible_bytes = $visibleTotal
            staged_bytes = $staged
            staged_visible_bytes = $visibleSpool
            index_bytes = [long](($files | Where-Object Name -eq 'autonomous-index-v1.bin' | Measure-Object -Property Length -Sum).Sum)
            compact = $compact
            transfer = $transfer
            blocks_opened = $blocks
        }
        $sample | ConvertTo-Json -Compress | Add-Content -LiteralPath $metrics -Encoding utf8
        if ($blocks -and $transfer -in @('ready', 'retry', 'declined')) {
            $stage = 'block_follower_opened'
            break
        }
        if ($process.HasExited) { break }
        Start-Sleep -Seconds 2
    } while ($true)
} finally {
    if (!$process.HasExited) {
        $process.Kill()
        $process.WaitForExit()
    }
}
$result = [ordered]@{ stop = $stage; sample = $sample; child_exit = $process.ExitCode }
$result | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $area 'end.json') -Encoding utf8
$result | ConvertTo-Json -Depth 4
