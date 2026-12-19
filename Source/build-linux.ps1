# Builds the Linux packages (.deb, .rpm, .tar.gz + PKGBUILD) for a wide range of
# distributions inside the GrinSightBuild WSL distribution: see build-linux.sh.
# Run: powershell -ExecutionPolicy Bypass -File .\Source\build-linux.ps1
# -LogDirectory (or GRINSIGHT_BUILD_LOGS) is where the log goes; C:\DHW\ui-probe\out by default.
param([ValidateSet('core','all')][string]$Phase='all',
      [string]$LogDirectory = $(if ($env:GRINSIGHT_BUILD_LOGS) { $env:GRINSIGHT_BUILD_LOGS } else { 'C:\DHW\ui-probe\out' }))
$ErrorActionPreference = 'Continue'
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$runId = [Guid]::NewGuid().ToString('N')
New-Item -ItemType Directory -Force -Path $LogDirectory | Out-Null
$log = Join-Path $LogDirectory "build-linux-$stamp-$runId.log"
$scriptPath = (Join-Path $PSScriptRoot 'build-linux.sh').Replace('\', '/')
$path = ([string](& wsl.exe -d GrinSightBuild --exec wslpath -a $scriptPath)).Trim()
if ($LASTEXITCODE -ne 0 -or !$path) { throw 'Cannot locate the selected checkout in WSL.' }
& wsl.exe -d GrinSightBuild -u root -- bash $path $Phase 2>&1 | ForEach-Object { $l = "$_"; if ($l -ne 'System.Management.Automation.RemoteException') { Write-Host $l; Add-Content -Path $log -Value $l -Encoding utf8 } }
$code = $LASTEXITCODE
Write-Host "exit=$code"
Add-Content -Path $log -Value "exit=$code" -Encoding utf8
Write-Host "Log: $log"
exit $code
