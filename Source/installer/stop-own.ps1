# Stop only matching executable paths from this installation.
param([string]$InstallRoot = $PSScriptRoot, [switch]$LegacyOnly)

$root = [IO.Path]::GetFullPath($InstallRoot)
$relative = @('bin\fly-paycore-host.exe','bin\fly-chain.exe','bin\fly-mailbox.exe','bin\fly-onion.exe')
if (-not $LegacyOnly) {
    $relative += @('GrinSight.exe','bin\grinsight-host.exe','bin\grinsight-chain.exe','bin\grinsight-mailbox.exe',
        'bin\grinsight-onion.exe','bin\grinsight-board.exe','bin\grinsight-exchange.exe','bin\lyrebird.exe')
}
$images = $relative | ForEach-Object { Join-Path $root $_ }
$names = $relative | ForEach-Object { [IO.Path]::GetFileNameWithoutExtension($_) }
foreach ($process in (Get-Process -Name $names -ErrorAction SilentlyContinue)) {
    if ($process.Path -and $images -contains $process.Path) {
        Stop-Process -InputObject $process -Force -ErrorAction SilentlyContinue
    }
}
