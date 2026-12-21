# GrinSight: offline tests for the wallet, chain and user interface on Windows.
# Writes one log in the Source folder. Changes nothing outside this Source folder; temporary files go to target\test-tmp
# (one probe file is created and removed in the shell's own TEMP).
$ErrorActionPreference = 'Continue'
# the script lives in Source\scripts\live: the root is Source, two folders up
$root = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path))
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$log = Join-Path $root "windows-tests-$stamp.log"
$env:CARGO_TARGET_DIR = Join-Path $root 'target'
$env:RUST_BACKTRACE = '0'
# The state tests mine chains with the Grin node's own code, which takes minutes. The mined chains are kept
# in target\test-chains\<hash of the code that mines them> and reused by every crate and every later run;
# when that code changes, the hash changes and the chains are mined again.
$kit = Join-Path $root 'chain\state\src\testkit.rs'
$kitHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $kit).Hash.Substring(0, 16)
$env:FLY_STATE_TEST_CHAINS = Join-Path $env:CARGO_TARGET_DIR "test-chains\$kitHash"
New-Item -ItemType Directory -Force -Path $env:FLY_STATE_TEST_CHAINS | Out-Null

# The tests and the C compiler need a writable temporary folder. The one the
# shell hands over is recorded and probed, then replaced for this run by a
# folder inside the build output, so the run does not depend on it.
$oldTmp = $env:TMP; $oldTemp = $env:TEMP
$probe = 'no temporary folder set'
if ($oldTemp) {
    $probeFile = Join-Path $oldTemp ("fly-probe-" + [guid]::NewGuid().ToString('N') + ".tmp")
    try { [IO.File]::WriteAllText($probeFile, 'x'); Remove-Item -LiteralPath $probeFile -Force; $probe = 'writable' }
    catch { $probe = 'NOT writable: ' + $_.Exception.Message }
}
$scratch = Join-Path $env:CARGO_TARGET_DIR 'test-tmp'
New-Item -ItemType Directory -Force -Path $scratch | Out-Null
$env:TMP = $scratch; $env:TEMP = $scratch

function Say($text) { $text | Out-File -FilePath $log -Append -Encoding utf8; Write-Host $text }

Say "started $(Get-Date -Format s)"
Say "shell TEMP: '$oldTemp' TMP: '$oldTmp' ($probe); this run uses '$scratch'"
Say ("user: " + [Environment]::UserName + "  elevated: " + ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator))
Say "mined test chains are kept in '$env:FLY_STATE_TEST_CHAINS'"
Say ("rustc: " + (cmd /c "rustc -V 2>&1"))
Say ("cargo: " + (cmd /c "cargo -V 2>&1"))
$summary = @()
$anyFailed = $false

# Run all suites for diagnostics; an earlier failure survives later passes.
function Invoke-GrinSightSuite([string]$crate, [string]$extra = '') {
    $label = "$crate $extra".Trim()
    Say "=== $label ==="
    $started = Get-Date
    $code = 1
    Push-Location -LiteralPath (Join-Path $root $crate) -ErrorAction Stop
    try {
        cmd /c "cargo test --locked --offline --no-fail-fast $extra 2>&1" | Out-File -FilePath $log -Append -Encoding utf8
        $code = $LASTEXITCODE
    } finally {
        Pop-Location
    }
    if ($code -ne 0) { $script:anyFailed = $true }
    $secs = [int]((Get-Date) - $started).TotalSeconds
    Say "exit=$code seconds=$secs"
    $script:summary += "$label exit=$code seconds=$secs"
}

$features = @{
    'mailbox-pipe' = '--features stub'
    'chain-pipe' = '--features stub'
    'onion-pipe' = '--features stub'
    'bridge' = '--features stub'
    'host' = '--features test-chain'
}
foreach ($crate in 'store', 'keys', 'mailbox', 'pipe-link', 'mailbox-pipe', 'chain-port', 'chain-pipe', 'onion-pipe', 'guard-os', 'board-pipe', 'exchange-pipe', 'i2p', 'wallet', 'bridge', 'host') {
    Invoke-GrinSightSuite "paycore/$crate" $features[$crate]
}
Invoke-GrinSightSuite 'debug-log'
Invoke-GrinSightSuite 'update'
foreach ($crate in 'headers', 'state') {
    Invoke-GrinSightSuite "chain/$crate" '--features testkit'
}
foreach ($crate in 'gpu-point', 'history-verify', 'kernel-verify', 'range-verify', 'tips', 'tor') {
    Invoke-GrinSightSuite "chain/$crate"
}
Invoke-GrinSightSuite 'chain/fly-chain' '--features test-net'
# The default feature set compiles an empty checkpoint_package test binary.
Invoke-GrinSightSuite 'chain/fly-chain' '--features test-net,history-proof --test checkpoint_package'
Invoke-GrinSightSuite 'chain/fly-chain' '--features test-net,header-proofs-probe'
Invoke-GrinSightSuite 'chain/fly-chain'
Say "=== fly-chain release without header-proofs-probe ==="
Push-Location (Join-Path $root 'chain\fly-chain') -ErrorAction Stop
$probeOutput = @(cmd /c "cargo run --release --locked --offline --quiet --bin fly-chain -- proofs 2>&1")
$probeCode = $LASTEXITCODE
Pop-Location
$probeOutput | Out-File -FilePath $log -Append -Encoding utf8
$probeOff = $probeCode -eq 2 -and ($probeOutput -match '--features header-proofs-probe').Count -eq 1
$summary += "chain/fly-chain proofs exit=$probeCode expected=2 deferred=$probeOff"
foreach ($crate in 'onion', 'tor-bridges', 'ui/safe-display', 'ui/host-link') {
    Invoke-GrinSightSuite $crate
}
. (Join-Path $root 'tools-release\windows-skia.ps1')
$savedSkia = Set-GrinSightWindowsSkia -StageDirectory (Join-Path $env:CARGO_TARGET_DIR 'skia')
try { Invoke-GrinSightSuite 'ui/app' '--lib' }
finally { Restore-GrinSightWindowsSkia $savedSkia }
$results = Select-String -Path $log -Pattern '^test result:' | Where-Object { $_.Line -notmatch ' 0 passed; 0 failed' } | ForEach-Object { $_.Line }
$failed = Select-String -Path $log -Pattern '^test .* FAILED$' | ForEach-Object { $_.Line }
$errors = Select-String -Path $log -Pattern '^error' | Select-Object -First 20 | ForEach-Object { $_.Line }
Say "=== summary ==="
$summary | ForEach-Object { Say $_ }
$results | ForEach-Object { Say $_ }
$failed | ForEach-Object { Say $_ }
$errors | ForEach-Object { Say $_ }
Say "finished $(Get-Date -Format s)"
Write-Host ""
Write-Host "Log: $log"
if ($anyFailed -or -not $probeOff) { exit 1 }
