# Build the programs beside the window. Each ends in one large crate that other cores cannot help with,
# so with enough memory three lanes run at the same time.
# A program always keeps the folder of its lane: the result does not depend on how many lanes ran at once.
function Invoke-GrinSightLanes {
    param([Parameter(Mandatory)][object[]]$Builds, # name, dir, bin, cargo (arguments), lane (0, 1 or 2)
          [Parameter(Mandatory)][string]$Target,   # the folder that packaging reads, also the folder of lane 0
          [Parameter(Mandatory)][string]$Triple,
          [Parameter(Mandatory)][string]$Logs)
    $counts = Join-Path $PSScriptRoot 'build-jobs.py'
    $lanes = & py -3 $counts lanes
    if ($LASTEXITCODE -ne 0 -or $lanes -notmatch '^[13]$') { throw 'Invalid lane count.' }
    $workers = if ($lanes -eq '3') { '4' } else { & py -3 $counts core }
    if ($LASTEXITCODE -ne 0 -or $workers -notmatch '^[1-8]$') { throw 'Invalid build job count.' }
    $plan = @($Builds | ForEach-Object {
        $folder = if ($_.lane) { "$Target-$($_.lane)" } else { $Target }
        [pscustomobject]@{ Name=$_.name; Dir=$_.dir; Bin=$_.bin; Cargo=[string[]]$_.cargo; Lane=$_.lane; Folder=$folder
                           Log=(Join-Path $Logs "build-$($_.name)-$Triple.log") } })
    # Assigned inside the branches: the value of an if statement would come apart into single programs.
    if ($lanes -eq '3') { $groups = @($plan | Group-Object Lane | ForEach-Object { , @($_.Group) }) } else { $groups = , $plan }
    $work = {
        param($list, $triple, $workers)
        foreach ($b in $list) {
            $env:CARGO_TARGET_DIR = $b.Folder
            Set-Location -LiteralPath $b.Dir
            $cargo = [string[]]$b.Cargo
            $watch = [Diagnostics.Stopwatch]::StartNew()
            $ErrorActionPreference = 'Continue'
            & cargo build --release --locked --offline --timings --jobs $workers --target $triple @cargo 2>&1 |
                ForEach-Object { "$_" } | Out-File -FilePath $b.Log -Encoding utf8
            $code = $LASTEXITCODE
            [pscustomobject]@{ Name=$b.Name; Code=$code; Seconds=[int]$watch.Elapsed.TotalSeconds; Log=$b.Log }
            if ($code -ne 0) { return }
        }
    }
    $running = @()
    try {
        foreach ($g in $groups) { $running += Start-Job -ScriptBlock $work -ArgumentList @($g), $Triple, $workers }
        $done = @($running | Receive-Job -Wait)
    } finally { $running | Remove-Job -Force }
    foreach ($r in $done) {
        Write-Host "$($r.Name) $Triple exit=$($r.Code) lanes=$lanes jobs=$workers seconds=$($r.Seconds)"
        if ($r.Code -ne 0) { Get-Content -LiteralPath $r.Log -Tail 25 | ForEach-Object { Write-Host "   $_" } }
    }
    if ($done.Count -ne $plan.Count -or @($done | Where-Object Code -ne 0).Count) { throw "Build failed for $Triple." }
    foreach ($b in $plan | Where-Object Lane) {
        $to = "$Target\$Triple\release"
        $null = [IO.Directory]::CreateDirectory($to)
        [IO.File]::Copy("$($b.Folder)\$Triple\release\$($b.Bin)", "$to\$($b.Bin)", $true)
    }
}
