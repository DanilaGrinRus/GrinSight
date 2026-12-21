# Check the Windows release's PE imports, including delay-loaded dependencies.
[CmdletBinding()]
param(
    [string]$RuntimeDirectory,
    [string[]]$BinaryPath,
    [string]$DumpbinPath
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'windows-crt.ps1')
$pins = Get-GrinSightCrtPins
$uiRoot = $null
if (-not $RuntimeDirectory -and -not $BinaryPath) {
    throw 'Specify a runtime directory, one or more PE files, or both.'
}

if (-not $DumpbinPath) {
    $command = Get-Command dumpbin.exe -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($command) { $DumpbinPath = $command.Source }
}
if (-not $DumpbinPath) {
    $programFilesX86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
    $vswhere = Join-Path $programFilesX86 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path -LiteralPath $vswhere -PathType Leaf) {
        $DumpbinPath = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
            -find 'VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe' |
            Sort-Object { [version]([regex]::Match($_, '\\MSVC\\([\d.]+)\\').Groups[1].Value) } -Descending |
            Select-Object -First 1
    }
}
if (-not $DumpbinPath -or -not (Test-Path -LiteralPath $DumpbinPath -PathType Leaf)) {
    throw 'dumpbin.exe was not found. Use the Visual Studio developer shell or specify -DumpbinPath.'
}
$dumpbin = (Get-Item -LiteralPath $DumpbinPath).FullName

$binaries = @(
    if ($RuntimeDirectory) {
        $runtime = Get-Item -LiteralPath $RuntimeDirectory
        Assert-GrinSightCrt -Directory $runtime.FullName
        $uiRoot = $runtime.FullName
        if (!(Test-Path -LiteralPath (Join-Path $uiRoot 'GrinSight.exe') -PathType Leaf)) {
            throw 'Missing GrinSight.exe in the Windows payload.'
        }
        $payload = @(Get-ChildItem -LiteralPath $runtime.FullName -File -Recurse -Force |
            Where-Object { $_.Extension -in '.exe', '.dll' })
        if (-not $payload) { throw 'RuntimeDirectory has no EXE or DLL files.' }
        $payload
    }
    foreach ($path in $BinaryPath) {
        Get-Item -LiteralPath $path
    }
) | Sort-Object -Property FullName -Unique

# The UCRT is part of Windows 10 and 11. List its Windows SDK contracts by
# name so an unknown contract in an import is still rejected.
$systemCrt = @('msvcp_win.dll', 'msvcrt.dll', 'ucrtbase.dll')
$systemCrt += @('conio', 'convert', 'environment', 'filesystem', 'heap', 'locale', 'math',
    'multibyte', 'private', 'process', 'runtime', 'stdio', 'string', 'time', 'utility') |
    ForEach-Object { "api-ms-win-crt-$_-l1-1-0.dll" }
$crtPattern = '^(?:vcruntime|msvcp|msvcr\d|ucrtbase|api-ms-win-crt-|concrt|vcomp).*\.dll$'

$violations = [Collections.Generic.List[string]]::new()
foreach ($binary in $binaries) {
    if ($binary.PSIsContainer -or $binary.Extension -notin '.exe', '.dll' -or
        ($binary.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected an EXE or DLL file: $($binary.FullName)"
    }

    $report = @(& $dumpbin /nologo /dependents $binary.FullName 2>&1)
    if ($LASTEXITCODE -ne 0 -or -not ($report -match '^File Type: (EXECUTABLE IMAGE|DLL)\s*$')) {
        throw "dumpbin could not read the PE file $($binary.FullName): $($report -join ' ')"
    }
    $dependencies = @($report | ForEach-Object {
        if ($_ -match '^\s+(.+?\.dll)\s*$') { $Matches[1] }
    } | Sort-Object -Unique)
    $osCrt = @($dependencies | Where-Object { $_ -in $systemCrt })
    $hash = (Get-FileHash -LiteralPath $binary.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Output ('WINDOWS_PE {0} SHA256={1} DLLS=[{2}] OS_CRT=[{3}]' -f
        $binary.FullName, $hash, ($dependencies -join ', '), ($osCrt -join ', '))

    # Only the window and its pinned CRT may depend on the app-local runtime.
    # Helpers, the portable launcher and the installer retain the static policy.
    $besideUi = $uiRoot -and $binary.DirectoryName -eq $uiRoot
    $localCrt = $besideUi -and $pins.Contains($binary.Name)
    if ($binary.Extension -eq '.dll' -and (!$localCrt -or $hash -ine $pins[$binary.Name])) {
        $violations.Add("Unexpected bundled DLL: $($binary.FullName)")
    }
    $allowLocal = $localCrt -or ($besideUi -and $binary.Name -eq 'GrinSight.exe')
    $externalCrt = @($dependencies | Where-Object {
        $_ -match $crtPattern -and $_ -notin $systemCrt -and !($allowLocal -and $pins.Contains($_))
    })
    if ($externalCrt) {
        $violations.Add("$($binary.FullName) requires $($externalCrt -join ', ')")
    }
}
if ($violations.Count) { throw ($violations -join [Environment]::NewLine) }
Write-Output "CHECKED_WINDOWS_PE_COUNT=$(@($binaries).Count)"
