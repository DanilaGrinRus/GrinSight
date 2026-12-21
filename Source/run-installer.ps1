# Compile an installer from a portable runtime. Installation checks require a
# clean Windows test account or Windows Sandbox and explicit opt-in.
param([string]$Pack = '', [string]$RuntimeDirectory = '',
      [string]$OutputDirectory = 'C:\DHW\dist',
      [string]$QaUi = '', [switch]$IsolatedInstallCheck)
if ($IsolatedInstallCheck -and (!$QaUi -or !(Test-Path -LiteralPath $QaUi -PathType Leaf))) { throw 'Provide -QaUi built with qa-tools.' }
$ErrorActionPreference = 'Continue'
$core = $PSScriptRoot
$dist = 'C:\DHW\dist'
. (Join-Path $PSScriptRoot 'package-version.ps1')
$packageVersion = Get-GrinSightPackageVersion
$version = $packageVersion.display
$appId = '{5C098D7D-3200-4C3C-8D58-419A276DC6CF}'
$mark = Get-GrinSightPackageMark
$name = "GrinSight-$version$mark-windows-x64-setup"

if ($RuntimeDirectory) {
    $src = (Get-Item -LiteralPath $RuntimeDirectory -ErrorAction Stop).FullName
} else {
    if (-not $Pack) {
        $Pack = Get-ChildItem -LiteralPath $dist -Directory |
            Where-Object { $_.Name -match '^GrinSight-\d{8}-\d{4}$' } |
            Sort-Object Name | Select-Object -Last 1 -ExpandProperty Name
    }
    if ($Pack -notmatch '^GrinSight-\d{8}-\d{4}$') {
        Write-Host 'No portable folder found. Run run-portable.ps1 or specify -RuntimeDirectory.'
        exit 2
    }
    $src = Join-Path $dist $Pack
}
$stage = Join-Path $OutputDirectory ("$name-" + [Guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $stage -ErrorAction Stop
$log = Join-Path $stage "build.log"
function Say($s) { Write-Host $s; Add-Content -Path $log -Value $s -Encoding utf8 }
function Sha($path) { (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLower() }
Say "started $(Get-Date -Format s)"
Say "pack: $src"

$iscc = @($env:GRINSIGHT_ISCC, "${env:ProgramFiles(x86)}\Inno Setup 7\ISCC.exe", "$env:ProgramFiles\Inno Setup 7\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 7\ISCC.exe") |
    Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
if (-not $iscc) { Say "Inno Setup 7.1.1 is required (ISCC.exe not found)."; exit 3 }
Say "iscc: $iscc"
$compilerVersion = & $iscc --version
if ($LASTEXITCODE -ne 0 -or "$compilerVersion" -ne '7.1.1') { Say "Expected Inno Setup 7.1.1, got $compilerVersion"; exit 3 }

# Check the UI runtime against the release pins before trusting the pack's own sums.
$ErrorActionPreference = 'Stop'
. (Join-Path $core 'tools-release\windows-crt.ps1')
Assert-GrinSightCrt -Directory $src
$crtFiles = @((Get-GrinSightCrtPins).Keys)
$ErrorActionPreference = 'Continue'
$programs = @('GrinSight.exe', 'bin\grinsight-host.exe', 'bin\grinsight-chain.exe', 'bin\grinsight-mailbox.exe', 'bin\grinsight-onion.exe', 'bin\lyrebird.exe', 'LICENSE-GPL-3.0.txt', 'LICENSE-lyrebird.txt', 'SKIA-LICENSE.txt') + $crtFiles
if (Test-Path -LiteralPath (Join-Path $src 'FONT-LICENSES.txt')) { $programs += 'FONT-LICENSES.txt' }
foreach ($helper in 'bin\grinsight-board.exe', 'bin\grinsight-exchange.exe') {
    if (Test-Path -LiteralPath (Join-Path $src $helper) -PathType Leaf) { $programs += $helper }
}
$sums = @{}
Get-Content -LiteralPath (Join-Path $src 'SHA256SUMS.txt') -ErrorAction SilentlyContinue | ForEach-Object {
    if ($_ -match '^([0-9a-f]{64})  (.+)$') { $sums[$Matches[2].Replace('/','\')] = $Matches[1] }
}
foreach ($f in $programs) {
    $p = Join-Path $src $f
    if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { Say "missing in the pack: $f"; exit 1 }
    if ($sums[$f] -ne (Sha $p)) { Say "the pack's own sum does not match: $f"; exit 1 }
}

# what the installed copy has of its own: its README, the mark, the sums of the installed set
$extra = Join-Path $stage 'installer-files'
New-Item -ItemType Directory -Force -Path $extra | Out-Null
Copy-Item -LiteralPath (Join-Path $core 'dist-files\README-installed.txt') -Destination (Join-Path $extra 'README.txt')
Set-Content -LiteralPath (Join-Path $extra 'installed.txt') -Encoding ascii -Value @(
    'GrinSight was put here by its installer.',
    'The wallet is not kept in this folder: it is in %LOCALAPPDATA%\GrinSight\data.',
    'Do not delete this file: without it the program looks for a wallet next to itself.')
$set = @{}
foreach ($f in $programs) { $set[$f] = $sums[$f] }
foreach ($f in 'README.txt', 'installed.txt') { $set[$f] = Sha (Join-Path $extra $f) }
$set['stop-own.ps1'] = Sha (Join-Path $core 'installer\stop-own.ps1')
$set['grinsight.ico'] = Sha (Join-Path $core 'installer\grinsight.ico')
$set['grinsight-install.marker'] = Sha (Join-Path $core 'installer\grinsight-install.marker')
($set.Keys | Sort-Object | ForEach-Object { "{0}  {1}" -f $set[$_], $_ }) | Out-File -FilePath (Join-Path $extra 'SHA256SUMS.txt') -Encoding ascii

$setup = Join-Path $stage "$name.exe"
$numeric = $packageVersion.windows
$built = & $iscc "/DAppVersion=$version" "/DNumericVersion=$numeric" "/DSourceDir=$src" "/DExtraDir=$extra" "/DOutDir=$stage" "/DOutName=$name" (Join-Path $core 'installer\grinsight.iss') 2>&1 | ForEach-Object { "$_" }
$code = $LASTEXITCODE
$built | Add-Content -Path $log -Encoding utf8
Say "iscc exit=$code"
if ($code -ne 0 -or -not (Test-Path -LiteralPath $setup)) { Say "the installer was not built"; exit 1 }
Say ("setup: $setup  {0:N0} bytes  sha256 {1}" -f (Get-Item -LiteralPath $setup).Length, (Sha $setup))
Say "version: $version"
# the installer itself must carry the project's mark: the largest picture of the .ico, byte for byte
$ico = [IO.File]::ReadAllBytes((Join-Path $core 'installer\grinsight.ico'))
$latin = [Text.Encoding]::GetEncoding(28591)
$at = [BitConverter]::ToInt32($ico, 18); $len = [BitConverter]::ToInt32($ico, 14)
$mark = $latin.GetString($ico, $at, $len)
$carries = $latin.GetString([IO.File]::ReadAllBytes($setup)).IndexOf($mark, [StringComparison]::Ordinal) -ge 0
Say ("icon: {0}" -f $(if ($carries) { "the installer carries grinsight.ico ($len bytes of its largest picture)" } else { 'THE INSTALLER DOES NOT CARRY grinsight.ico' }))
if (-not $carries) { exit 1 }

Write-Output "BUILT_SETUP=$setup"
if (-not $IsolatedInstallCheck) {
    Say 'Installer compiled. Running it is an explicit check for an isolated account.'
    exit 0
}

# A /DIR override does not isolate the uninstall registration.
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\' + $appId + '_is1'
if (Test-Path -LiteralPath $key) {
    Say 'The GrinSight install check requires a fresh Windows test account.'
    exit 1
}
$check = Join-Path $stage 'isolated-check'
$app = Join-Path $check 'app'
New-Item -ItemType Directory -Path $check -ErrorAction Stop | Out-Null
function RunTimed($file, [string[]]$argv, [int]$seconds) {
    $p = Start-Process -FilePath $file -ArgumentList $argv -PassThru -WindowStyle Hidden
    $null = $p.Handle
    if (-not $p.WaitForExit($seconds * 1000)) { try { $p.Kill() } catch {}; return 124 }
    $p.WaitForExit()
    return [int]$p.ExitCode
}
$failed = 0
$code = RunTimed $setup @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/NOICONS', '/CURRENTUSER', ('/DIR="{0}"' -f $app), ('/LOG="{0}\install.log"' -f $check)) 300
Say "install exit=$code"
if ($code -ne 0) { $failed++ }
if ($failed -eq 0) {
    try { Assert-GrinSightCrt -Directory $app }
    catch { Say "Installed CRT check failed: $_"; $failed++ }
}
foreach ($f in ($set.Keys | Sort-Object)) {
    $p = Join-Path $app $f
    $same = (Test-Path -LiteralPath $p -PathType Leaf) -and ((Sha $p) -eq $set[$f])
    Say ("installed {0,-28} {1}" -f $f, $(if ($same) { 'same as packed' } else { 'DIFFERS OR MISSING' }))
    if (-not $same) { $failed++ }
}
$uninstaller = Join-Path $app 'unins000.exe'
if (-not (Test-Path -LiteralPath $uninstaller)) { Say "no uninstaller in the installed folder"; $failed++ }
# the installed programs, driven by the interface scenario, with profiles of the check's own
if ($failed -eq 0) {
    $scn = Join-Path $check 'scenario'
    $scenarioArgs = @('--scenario', ('"{0}\out"' -f $scn),
        '--host', ('"{0}\bin\grinsight-host.exe"' -f $app),
        '--profile', ('"{0}\profiles"' -f $scn), '--guard-dir', ('"{0}\guards"' -f $scn))
    $smoke = Start-Process -FilePath (Join-Path $app 'GrinSight.exe') -ArgumentList '--check-install' -Wait -PassThru -NoNewWindow
    if ($smoke.ExitCode -ne 0) { $failed++ }
    $p = Start-Process -FilePath $QaUi -ArgumentList $scenarioArgs -Wait -PassThru -NoNewWindow -RedirectStandardError (Join-Path $check 'scenario.err')
    Say "scenario exit=$($p.ExitCode)"
    if ($p.ExitCode -ne 0) { $failed++ }
    if (Test-Path "$scn\out\scenario.log") { Get-Content "$scn\out\scenario.log" | Select-Object -Last 1 | ForEach-Object { Say "scenario: $_" } }
}
if (Test-Path -LiteralPath $uninstaller) {
    $code = RunTimed $uninstaller @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART') 300
    # the uninstaller hands over to a copy of itself, returns at once and removes itself last
    for ($i = 0; $i -lt 60 -and @(Get-ChildItem -LiteralPath $app -Recurse -File -ErrorAction SilentlyContinue).Count -ne 0; $i++) { Start-Sleep 1 }
    $left = @(Get-ChildItem -LiteralPath $app -Recurse -File -ErrorAction SilentlyContinue)
    Say "uninstall exit=$code; files left in the program folder: $($left.Count)"
    if ($code -ne 0 -or $left.Count -ne 0) { $failed++; $left | ForEach-Object { Say "  left: $($_.FullName)" } }
    if (Test-Path -LiteralPath $key) { Say "the uninstall entry is still registered"; $failed++ }
}
Say "installer check: $(if ($failed -eq 0) { 'passed' } else { "FAILED ($failed)" })"
Say "finished $(Get-Date -Format s)"
if ($failed -ne 0) { exit 1 }
Write-Output "VERIFIED_SETUP=$setup"
