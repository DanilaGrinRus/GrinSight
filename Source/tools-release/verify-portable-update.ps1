# Run the verifier embedded in the Windows one-file portable with both pipes attached.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Portable,
    [Parameter(Mandatory)][ValidatePattern('\A[0-9]+\.[0-9]+\.[0-9]+[A-Z]?\z')][string]$PreviousVersion,
    [Parameter(Mandatory)][ValidatePattern('\A[0-9]+\.[0-9]+\.[0-9]+[A-Z]?\z')][string]$ReleaseVersion,
    [Parameter(Mandatory)][string]$ReleaseDirectory,
    [ValidatePattern('\A[a-z0-9-]+\z')][string]$AssetKind = 'windows-portable'
)

$ErrorActionPreference = 'Stop'
$start = [Diagnostics.ProcessStartInfo]::new()
$start.FileName = (Resolve-Path -LiteralPath $Portable).ProviderPath
$start.WorkingDirectory = (Resolve-Path -LiteralPath $ReleaseDirectory).ProviderPath
if (-not [IO.File]::Exists($start.FileName) -or -not [IO.Directory]::Exists($start.WorkingDirectory)) {
    throw 'Specify a portable executable and a release directory.'
}
$start.Arguments = "--verify-update $PreviousVersion $ReleaseVersion $AssetKind ."
$start.UseShellExecute = $false
$start.CreateNoWindow = $true
$start.RedirectStandardOutput = $true
$start.RedirectStandardError = $true
$start.StandardOutputEncoding = [Text.Encoding]::UTF8
$start.StandardErrorEncoding = [Text.Encoding]::UTF8

$process = [Diagnostics.Process]::Start($start)
try {
    $output = $process.StandardOutput.ReadToEndAsync()
    $diagnostics = $process.StandardError.ReadToEndAsync()
    $process.WaitForExit()
    [Console]::Out.Write($output.GetAwaiter().GetResult())
    [Console]::Error.Write($diagnostics.GetAwaiter().GetResult())
    $code = $process.ExitCode
} finally {
    $process.Dispose()
}
exit $code
