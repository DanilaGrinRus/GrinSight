$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
Add-Type -AssemblyName System.Windows.Forms
$saving = $env:GRINSIGHT_CHECKPOINT_ACTION -eq 'save'
$bundle = $env:GRINSIGHT_CHECKPOINT_ACTION -eq 'bundle'
$dialog = if ($saving) { New-Object System.Windows.Forms.SaveFileDialog } else { New-Object System.Windows.Forms.OpenFileDialog }
try {
    $dialog.RestoreDirectory = $true
    $dialog.Title = $env:GRINSIGHT_POINT_TITLE
    if ($saving) {
        $dialog.Filter = 'GSHP (*.gshp)|*.gshp'
        $dialog.DefaultExt = 'gshp'
        $dialog.FileName = $env:GRINSIGHT_POINT_FILENAME
        $dialog.OverwritePrompt = $true
    } else {
        $dialog.CheckFileExists = $true
        $dialog.Multiselect = $true
        $dialog.Filter = if ($bundle) {
            'GSZKR Mainnet 4 149 868 (*.gsz, *.gskpoint, *.gsk51, *.gsrpoint)|*.gsz;*.gskpoint;*.gsk51;*.gsrpoint'
        } else {
            'M3 + M5.1 (*.gsz, *.gsk51)|*.gsz;*.gsk51'
        }
    }
    if ($dialog.ShowDialog() -ne 'OK') { [Console]::Write('null'); return }
    if ($saving) {
        [Console]::Write((ConvertTo-Json -Compress -InputObject $dialog.FileName))
    } elseif (($bundle -and $dialog.FileNames.Count -in 1,4) -or (!$bundle -and $dialog.FileNames.Count -eq 2)) {
        [Console]::Write((ConvertTo-Json -Compress -InputObject @($dialog.FileNames)))
    } else {
        [Console]::Write('[]')
    }
} finally {
    $dialog.Dispose()
}
