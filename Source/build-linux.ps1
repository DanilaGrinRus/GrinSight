# Builds the Linux packages (.deb, .rpm, .tar.gz + PKGBUILD) for a wide range of
# distributions inside the GrinSightBuild WSL distribution: see build-linux.sh.
# Run: powershell -ExecutionPolicy Bypass -File .\Source\build-linux.ps1
# -LogDirectory (or GRINSIGHT_BUILD_LOGS) is where the log goes; dist beside Source by default.
param([ValidateSet('core','all','check-ui')][string]$Phase='all',
      [string]$LogDirectory = $(if ($env:GRINSIGHT_BUILD_LOGS) { $env:GRINSIGHT_BUILD_LOGS } else { Join-Path (Split-Path -Parent $PSScriptRoot) 'dist' }))
$ErrorActionPreference = 'Continue'
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$runId = [Guid]::NewGuid().ToString('N')
New-Item -ItemType Directory -Force -Path $LogDirectory | Out-Null
$log = Join-Path $LogDirectory "build-linux-$stamp-$runId.log"
$scriptPath = (Join-Path $PSScriptRoot 'build-linux.sh').Replace('\', '/')
$path = ([string](& wsl.exe -d GrinSightBuild --exec wslpath -a $scriptPath)).Trim()
if ($LASTEXITCODE -ne 0 -or !$path) { throw 'Cannot locate the selected checkout in WSL.' }
# Keep the release inputs when this wrapper is called outside the packaging runner.
$previous = $env:WSLENV
try {
    $forward = foreach ($name in 'GRINSIGHT_RELEASE_SOURCE_TREE','GRINSIGHT_VENDOR_FINGERPRINT','GRINSIGHT_WITH_EXCHANGE','CARGO_BUILD_JOBS') {
        if ([Environment]::GetEnvironmentVariable($name) -and $previous -notmatch "(^|:)$name(/|:|$)") { "$name/u" }
    }
    # folders: WSLENV turns the Windows path into the one Linux sees
    $forward = @($forward) + @(foreach ($name in 'GRINSIGHT_TOOLS','GRINSIGHT_SKIA_CACHE','GRINSIGHT_PUBLISH') {
        if ([Environment]::GetEnvironmentVariable($name) -and $previous -notmatch "(^|:)$name(/|:|$)") { "$name/up" }
    })
    $env:WSLENV = (@($previous) + @($forward) | Where-Object { $_ }) -join ':'
    & wsl.exe -d GrinSightBuild -u root --exec bash $path $Phase 2>&1 | ForEach-Object { $l = "$_"; if ($l -ne 'System.Management.Automation.RemoteException') { Write-Host $l; Add-Content -Path $log -Value $l -Encoding utf8 } }
    $code = $LASTEXITCODE
} finally {
    $env:WSLENV = $previous
}
Write-Host "exit=$code"
Add-Content -Path $log -Value "exit=$code" -Encoding utf8
Write-Host "Log: $log"
exit $code
