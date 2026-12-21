# A Windows Skia executable is required. The supplied file is only read.
param([Parameter(Mandatory)][string]$WindowExe)
$ErrorActionPreference = 'Stop'
$tools = Join-Path (Split-Path $PSScriptRoot -Parent) 'tools-release'
. (Join-Path $tools 'windows-crt.ps1')
$verify = Join-Path $tools 'verify-windows-runtime.ps1'
$test = Join-Path ([IO.Path]::GetTempPath()) ('gs-crt-' + [guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $test
$ui = Join-Path $test 'GrinSight.exe'
[IO.File]::Copy((Get-Item -LiteralPath $WindowExe).FullName, $ui)

function Assert-Rejected([scriptblock]$Check, [string]$Reason) {
    try { $null = & $Check }
    catch {
        if ($_.Exception.Message -notlike "*$Reason*") { throw }
        Write-Output "PASS rejected $Reason"
        return
    }
    throw "Expected rejection: $Reason"
}

Assert-Rejected { Assert-GrinSightCrt -Directory $test } 'msvcp140.dll'
Copy-GrinSightCrt -Destination $test
$report = @(& $verify -RuntimeDirectory $test)
if ($report -notcontains 'CHECKED_WINDOWS_PE_COUNT=4') { throw 'Missing PE check' }
if (!($report -match 'GrinSight.exe .*DLLS=.*msvcp140.dll')) { throw 'Expected a Skia window with app-local CRT' }
Write-Output 'PASS Windows UI and pinned DLLs'
Assert-Rejected { & $verify -BinaryPath $ui } 'requires'
$bin = [IO.Directory]::CreateDirectory((Join-Path $test 'bin')).FullName
$helper = Join-Path $bin 'helper.exe'
[IO.File]::Copy($ui, $helper)
Assert-Rejected { & $verify -RuntimeDirectory $test } 'helper.exe requires'
[IO.File]::Delete($helper)
$crt = Join-Path $test 'msvcp140.dll'
[IO.File]::Copy($crt, (Join-Path $bin 'msvcp140.dll'))
Assert-Rejected { & $verify -RuntimeDirectory $test } 'Unexpected bundled DLL'
[IO.File]::Copy($crt, (Join-Path $test 'extra.dll'))
Assert-Rejected { & $verify -RuntimeDirectory $test } 'extra.dll'
$bytes = [IO.File]::ReadAllBytes($crt)
$bytes[0] = $bytes[0] -bxor 1
[IO.File]::WriteAllBytes($crt, $bytes)
Assert-Rejected { & $verify -RuntimeDirectory $test } 'Unexpected Windows CRT file'
Assert-Rejected { Copy-GrinSightCrt -Destination $bin -RedistDirectory $test } 'Unexpected Windows CRT file'
