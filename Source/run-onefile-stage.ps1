# Build a fresh portable from explicitly selected executables.
# Staging by modification time could put an older program under the current release number.
param(
    [Parameter(Mandatory)][string]$BaseExe,
    [Parameter(Mandatory)][string]$WindowExe,
    [Parameter(Mandatory)][string]$ChainExe,
    [Parameter(Mandatory)][string]$HostExe,
    [Parameter(Mandatory)][string]$OutputDir,
    [Parameter(Mandatory)][string]$MailboxExe,
    [Parameter(Mandatory)][string]$OnionExe
)
$ErrorActionPreference = 'Stop'
& (Join-Path $PSScriptRoot 'run-autonomous-portable.ps1') @PSBoundParameters
