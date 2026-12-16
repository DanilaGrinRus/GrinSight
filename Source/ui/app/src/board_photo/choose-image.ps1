$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
Add-Type -AssemblyName System.Windows.Forms
$dialog = New-Object System.Windows.Forms.OpenFileDialog
try {
    $dialog.Title = 'GrinSight'
    $dialog.RestoreDirectory = $true
    $dialog.Multiselect = $false
    $dialog.DereferenceLinks = $false
    $dialog.CheckFileExists = $true
    $dialog.Filter = 'JPEG, PNG, WebP|*.jpeg;*.jpg;*.png;*.webp'
    if ($dialog.ShowDialog() -ne 'OK') { [Console]::Write('null'); return }
    $path = $dialog.FileName
    if ($path -notmatch '^[a-zA-Z]:\\') { throw 'Not a local file' }
    $drive = [IO.DriveInfo]::new([IO.Path]::GetPathRoot($path))
    if ($drive.DriveType -notin 'Fixed','Removable') { throw 'Not a local drive' }
    $file = [IO.FileInfo]::new($path)
    for ($item = $file; $null -ne $item;) {
        if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) { throw 'Link' }
        if ($item -is [IO.FileInfo]) { $item = $item.Directory } else { $item = $item.Parent }
    }
    [Console]::Write((ConvertTo-Json -Compress -InputObject $path))
} finally {
    $dialog.Dispose()
}
