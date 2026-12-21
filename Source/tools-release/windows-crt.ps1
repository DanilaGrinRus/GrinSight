# App-local x64 CRT for the Skia window. Pinned from the signed Microsoft
# VC143 redistributables (14.44.35211.0), never copied from System32 or PATH.
function Get-GrinSightCrtPins {
    return [ordered]@{
        'msvcp140.dll'       = '0F885B509A685D2BBFA652FED26B5FB31D88FBDAB0A978C641D1C7B8AA460AA9'
        'vcruntime140.dll'   = 'D5E4D9A3E835FA679450145D6A7D94E36573A509317111904D9B3712C30D9066'
        # Imported by msvcp140.dll even if not directly imported by the UI.
        'vcruntime140_1.dll' = '1F2D41C4AA5DB0BC33EBF7B66D72943A817D7CE6CBE880502A9403823633093F'
    }
}

function Assert-GrinSightCrt([string]$Directory) {
    $dir = Get-Item -LiteralPath $Directory -Force -ErrorAction Stop
    if (!$dir.PSIsContainer -or ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Invalid CRT directory: $Directory"
    }
    $pins = Get-GrinSightCrtPins
    foreach ($name in $pins.Keys) {
        $file = Get-Item -LiteralPath (Join-Path $dir.FullName $name) -Force -ErrorAction Stop
        if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
            (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256 -ErrorAction Stop).Hash -cne $pins[$name]) {
            throw "Unexpected Windows CRT file: $($file.FullName)"
        }
    }
}

function Copy-GrinSightCrt([string]$Destination, [string]$RedistDirectory = $env:GRINSIGHT_VC_REDIST) {
    if (!$RedistDirectory) {
        $vswhere = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Microsoft Visual Studio\Installer\vswhere.exe'
        $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if ($LASTEXITCODE -or !$vs) { throw 'Visual Studio C++ tools not found. Set GRINSIGHT_VC_REDIST.' }
        $RedistDirectory = Join-Path $vs 'VC\Redist\MSVC\14.44.35112\x64\Microsoft.VC143.CRT'
    }
    # Check the source before copying and the final bytes before any UI runs.
    Assert-GrinSightCrt -Directory $RedistDirectory
    $dir = Get-Item -LiteralPath $Destination -Force -ErrorAction Stop
    if (!$dir.PSIsContainer -or ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Invalid CRT destination: $Destination"
    }
    foreach ($name in (Get-GrinSightCrtPins).Keys) {
        [IO.File]::Copy((Join-Path $RedistDirectory $name), (Join-Path $dir.FullName $name), $false)
    }
    Assert-GrinSightCrt -Directory $dir.FullName
}
