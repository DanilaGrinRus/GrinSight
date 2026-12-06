# Makes Source\chain\headers\points\main.hints: 421 pairs "height, hash" that
# split the download from genesis into parts for several peers (about 17 KB).
# The pairs are taken from the sampled proof of history of the built-in point
# (points\main.history), so the script is run again whenever that point is
# replaced. The hints prove nothing: every header is checked in order anyway.
param([string]$Source = (Split-Path -Parent $PSScriptRoot))
$ErrorActionPreference = 'Stop'
$headers = Join-Path $Source 'chain\headers'
$file = Join-Path $headers 'points\main.hints'
if (-not (Test-Path -LiteralPath $file)) {
    # the crate includes the file: an empty table lets it build the first time
    [IO.File]::WriteAllBytes($file, [Text.Encoding]::ASCII.GetBytes('GSHINTS1') + [BitConverter]::GetBytes([uint64]1) + (New-Object byte[] 32))
}
Push-Location $headers
try {
    # cargo writes its progress to the error stream: that is not a failure
    $ErrorActionPreference = 'Continue'
    & cargo.exe run --offline --locked --release --example make_hints --features history-proof -- $file 2>&1 | ForEach-Object { "$_" }
    $ErrorActionPreference = 'Stop'
    if ($LASTEXITCODE -ne 0) { throw "make_hints failed: $LASTEXITCODE" }
} finally { Pop-Location }
"SHA256=" + (Get-FileHash -Algorithm SHA256 -LiteralPath $file).Hash.ToLowerInvariant()
