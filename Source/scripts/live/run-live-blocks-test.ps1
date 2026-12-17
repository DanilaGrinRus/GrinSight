# GrinSight v0.2: the chain process follows the real networks with BLOCKS, from the collected state to the tip.
# THIS ONE USES THE NETWORK. It connects DIRECTLY (not through Tor) to public Grin nodes, as an ordinary
# Grin peer: those nodes see this computer's address. It asks for block headers and for the segments of the
# state (the bitmap of unspent outputs, the unspent outputs, the ends of two more trees): a few thousand
# small requests on Mainnet - and then for every block from that state to the tip, some three thousand of
# them. No wallet, no keys, no funds are involved, and nothing
# is sent to the chain. The starting points are DEVELOPMENT points: nobody vouches for them.
#
# Run from any folder:   powershell -ExecutionPolicy Bypass -File C:\DHW\GrinSight\repo\Source\scripts\live\run-live-blocks-test.ps1
# One network only:      ... -File C:\DHW\GrinSight\repo\Source\scripts\live\run-live-blocks-test.ps1 -Network test      (or main)
# A node of your own:    ... -File C:\DHW\GrinSight\repo\Source\scripts\live\run-live-blocks-test.ps1 -Network test -Peer 192.168.1.5:13414
# Builds the program first (a few minutes if it was not built before). Uses the vendored crates; downloads
# nothing. Writes one log in the Source folder. Headers, state and blocks are kept in target\live-headers (the
# same directory the other live tests use), so what they collected is not fetched again, and a second run
# shows what a restart finds ("blocks: ... kept=...").
param([ValidateSet('both', 'test', 'main')][string]$Network = 'both', [string[]]$Peer = @(), [int]$Seconds = 3600, [int]$RollAfter = 0)
$ErrorActionPreference = 'Continue'
# the script lives in Source\scripts\live: the root is Source, two folders up
$root = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path))
$stamp = Get-Date -Format 'yyyyMMdd-HHmm'
$log = Join-Path $root "live-blocks-test-$stamp.log"
$env:CARGO_TARGET_DIR = Join-Path $root 'target'
$env:RUST_BACKTRACE = '0'
$scratch = Join-Path $env:CARGO_TARGET_DIR 'test-tmp'
New-Item -ItemType Directory -Force -Path $scratch | Out-Null
$env:TMP = $scratch; $env:TEMP = $scratch

function Say($text) { $text | Out-File -FilePath $log -Append -Encoding utf8; Write-Host $text }

Say "started $(Get-Date -Format s)"
Say ("rustc: " + (cmd /c "rustc -V 2>&1"))
if ($Network -eq 'both' -and $Peer.Count -gt 0) {
    Say "-Peer names a node of one network: give -Network test or -Network main with it"
    exit 2
}
Say "=== chain/fly-chain: build (release: checking a few million hashes is slow otherwise) ==="
Push-Location (Join-Path $root 'chain\fly-chain')
$started = Get-Date
cmd /c "cargo build --release 2>&1" | Out-File -FilePath $log -Append -Encoding utf8
$code = $LASTEXITCODE
Pop-Location
Say ("exit=$code seconds=" + [int]((Get-Date) - $started).TotalSeconds)
$exe = Join-Path $env:CARGO_TARGET_DIR 'release\fly-chain.exe'
if ($code -ne 0 -or -not (Test-Path $exe)) {
    Select-String -Path $log -Pattern '^error' | Select-Object -First 20 | ForEach-Object { Say $_.Line }
    Say "the program was not built"
    Write-Host ""; Write-Host "Log: $log"
    exit 1
}
$summary = @()
$worst = 0
$nets = if ($Network -eq 'both') { @('test', 'main') } else { @($Network) }
foreach ($net in $nets) {
    $data = Join-Path $env:CARGO_TARGET_DIR "live-headers\$net"
    New-Item -ItemType Directory -Force -Path $data | Out-Null
    $arguments = @('blocks', '--network', $net, '--data', $data, '--seconds', "$Seconds")
    foreach ($p in $Peer) { $arguments += @('--peer', $p) }
    # a trial of collecting the state anew: the archive block need be only this many blocks above the state
    # (a week's worth otherwise), and the run goes on until the new state is in use
    if ($RollAfter -gt 0) { $arguments += @('--roll-after', "$RollAfter") }
    Say "=== $net ==="
    $started = Get-Date
    & $exe @arguments 2>&1 | ForEach-Object { Say "$_" }
    $code = $LASTEXITCODE
    if ($code -ne 0 -and $worst -eq 0) { $worst = $code }
    $secs = [int]((Get-Date) - $started).TotalSeconds
    Say "exit=$code seconds=$secs"
    # since 0.4.9B the state in use, with its blocks, may live in a folder of its own
    $file = @($data, (Join-Path $data 'rolled-archive-v1'), (Join-Path $data 'staged-archive-v1')) | ForEach-Object { Join-Path $_ 'blocks.dat' } |
        Where-Object { Test-Path $_ } | Sort-Object { (Get-Item $_).LastWriteTimeUtc } | Select-Object -Last 1
    $size = if ($file) { (Get-Item $file).Length } else { 0 }
    $summary += "$net exit=$code seconds=$secs blocks_file_bytes=$size"
}
Say "=== summary ==="
$summary | ForEach-Object { Say $_ }
# read the log to the end first: writing into it while it is being read would never finish
$lines = @(Select-String -Path $log -Pattern '^(start|opened|synced|state|blocks|rolled|applied|timeout|failed):' | ForEach-Object { $_.Line })
$lines | ForEach-Object { Say $_ }
Say "finished $(Get-Date -Format s)"
Write-Host ""
Write-Host "Log: $log"
# the caller gets the first failed run of a network; 0 only when every run passed
exit $worst
