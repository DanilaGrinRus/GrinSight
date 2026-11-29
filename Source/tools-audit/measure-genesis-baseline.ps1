param(
    [Parameter(Mandatory=$true)][string] $Binary,
    [Parameter(Mandatory=$true)][string] $Output,
    [uint64[]] $Rows = @(100000, 1000000, 4200000)
)

$ErrorActionPreference = 'Stop'
$benchExe = (Resolve-Path -LiteralPath $Binary).Path
if (Test-Path -LiteralPath $Output) {
    throw 'Choose a new folder for the benchmark files.'
}
$benchOut = (New-Item -ItemType Directory -Path $Output).FullName

function Measure-Bench([string] $Mode, [uint64] $Count, [string] $Journal) {
    $outPath = Join-Path $benchOut "$Mode-$Count.json"
    $errPath = Join-Path $benchOut "$Mode-$Count.stderr"
    $proc = Start-Process -FilePath $benchExe -ArgumentList @($Mode, ('"' + $Journal + '"'), $Count) `
        -WindowStyle Hidden -RedirectStandardOutput $outPath -RedirectStandardError $errPath -PassThru
    $peak = 0
    while ($true) {
        $proc.Refresh()
        if ($proc.HasExited) {
            break
        }
        $peak = [Math]::Max($peak, $proc.PeakWorkingSet64)
        Start-Sleep -Milliseconds 40
    }
    $proc.WaitForExit()
    if ($proc.ExitCode -ne 0) {
        throw ("Benchmark {0} ({1} headers) exited {2}. See {3}" -f $Mode, $Count, $proc.ExitCode, $errPath)
    }
    $row = (Get-Content -LiteralPath $outPath -Raw -Encoding utf8 | ConvertFrom-Json)
    $row | Add-Member -NotePropertyName 'peak_working_set_bytes' -NotePropertyValue $peak
    $row | ConvertTo-Json -Compress
}

foreach ($size in $Rows) {
    $journal = Join-Path $benchOut "synthetic-$size.bin"
    foreach ($mode in @('generate', 'reject', 'decode', 'build')) {
        Measure-Bench $mode $size $journal
    }
}
