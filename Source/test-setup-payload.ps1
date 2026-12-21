# Read-only acceptance of an extracted setup when the current Windows account has an installation.
param([Parameter(Mandatory)][string]$ExtractedApp, [Parameter(Mandatory)][string]$Runtime,
      [Parameter(Mandatory)][string]$SetupExtra)
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot 'tools-release\windows-crt.ps1')
$app=(Get-Item -LiteralPath $ExtractedApp).FullName
Assert-GrinSightCrt -Directory $Runtime
Assert-GrinSightCrt -Directory $app
$files=@{}
# The exchange program is in a build made with -WithExchange only: the setup
# has to carry it exactly when the files it was packed from do.
$programs = @('GrinSight.exe','bin\grinsight-host.exe','bin\grinsight-chain.exe','bin\grinsight-mailbox.exe','bin\grinsight-onion.exe','bin\grinsight-board.exe','bin\lyrebird.exe')
$programs += @((Get-GrinSightCrtPins).Keys)
if (Test-Path -LiteralPath (Join-Path $Runtime 'bin\grinsight-exchange.exe')) { $programs += 'bin\grinsight-exchange.exe' }
foreach ($name in ($programs + @('FONT-LICENSES.txt','SKIA-LICENSE.txt','LICENSE-lyrebird.txt','LICENSE-GPL-3.0.txt'))) {
    $files[$name] = Join-Path $Runtime $name
}
foreach ($name in 'README.txt','installed.txt','SHA256SUMS.txt') { $files[$name]=Join-Path $SetupExtra $name }
foreach ($name in 'stop-own.ps1','grinsight.ico','grinsight-install.marker') { $files[$name]=Join-Path "$PSScriptRoot\installer" $name }
$actual=@(Get-ChildItem -LiteralPath $app -File -Recurse -Force | ForEach-Object { $_.FullName.Substring($app.Length+1) })
if (Compare-Object @($files.Keys | Sort-Object) @($actual | Sort-Object)) {throw 'The extracted setup has an unexpected set of files.'}
foreach ($name in $files.Keys) {
    $sha=(Get-FileHash -LiteralPath $files[$name]).Hash
    if ((Get-FileHash -LiteralPath (Join-Path $app $name)).Hash -ne $sha) {throw "Setup differs for $name"}
}
Write-Output "PASS SHA-256 equality for all $($files.Count) setup files"
