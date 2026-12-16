# Exercise the same JSON-to-encoded-flags path as both Windows build entry points.
$ErrorActionPreference = 'Stop'
$source = Split-Path -Parent $PSScriptRoot
$helper = Join-Path $source 'tools-release\build-paths.py'
foreach ($script in 'build-windows-release.ps1','build-android.ps1') {
    $tokens = $null
    $errors = $null
    $null = [System.Management.Automation.Language.Parser]::ParseFile(
        (Join-Path $source $script), [ref]$tokens, [ref]$errors)
    if ($errors) { throw $errors[0] }
}
$previous = $env:CARGO_ENCODED_RUSTFLAGS
try {
    $sep = [string][char]31
    $env:CARGO_ENCODED_RUSTFLAGS = @('-C','opt-level=1') -join $sep
    $folder = Join-Path $source 'path with spaces'
    $encoded = & py -3 $helper json $folder
    if ($LASTEXITCODE -ne 0) { throw 'Cannot create flags.' }
    [string[]]$flags = ConvertFrom-Json -InputObject $encoded
    $options = ($flags + @('-L', "native=$folder")) -join [char]31
    $parts = $options -split $sep
    if ($parts[0] -ne '-C' -or $parts[1] -ne 'opt-level=1' -or
        $parts[-2] -ne '-L' -or $parts[-1] -ne "native=$folder" -or
        $parts -notcontains "--remap-path-prefix=$folder=/build/target") {
        throw 'Encoded flags lost a setting or split a path.'
    }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $previous
}
& py -3 -B (Join-Path $PSScriptRoot 'test-release-paths.py')
exit $LASTEXITCODE
