$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
Add-Type -AssemblyName System.Windows.Forms
# Query the reparse tag without opening the target of a link. Only the
# Windows Cloud Files family (CLOUD through CLOUD_F) is accepted here.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;
public static class PhotoItem {
    [StructLayout(LayoutKind.Sequential)]
    struct TagInfo { public uint attributes, tag; }
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern SafeFileHandle CreateFileW(string name, uint access, uint share,
        IntPtr security, uint mode, uint flags, IntPtr template);
    [DllImport("kernel32.dll")]
    static extern bool GetFileInformationByHandleEx(SafeFileHandle file,
        int kind, out TagInfo info, uint size);
    public static bool IsCloud(string path) {
        const uint openReparsePoint = 0x00200000, backupSemantics = 0x02000000;
        using (var file = CreateFileW(path, 0, 7, IntPtr.Zero, 3,
                                      openReparsePoint | backupSemantics, IntPtr.Zero)) {
            TagInfo info;
            return !file.IsInvalid && GetFileInformationByHandleEx(file, 9, out info, 8)
                && (info.tag & 0xffff0fffu) == 0x9000001au;
        }
    }
}
'@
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
        if (($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0 -and
            ![PhotoItem]::IsCloud($item.FullName)) { throw 'Link' }
        if ($item -is [IO.FileInfo]) { $item = $item.Directory } else { $item = $item.Parent }
    }
    [Console]::Write((ConvertTo-Json -Compress -InputObject $path))
} finally {
    $dialog.Dispose()
}
