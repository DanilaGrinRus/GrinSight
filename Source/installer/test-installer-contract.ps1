# Offline ownership and uninstall contract. Does not run either installer.
param([string]$PriorInstallerFile, [switch]$CurrentOnly)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$source = Join-Path $PSScriptRoot 'grinsight.iss'
$identity = '{5C098D7D-3200-4C3C-8D58-419A276DC6CF}'

function Read-Section([string]$Text, [string]$Name) {
    $section = [regex]::Match($Text, '(?ms)^\[' + [regex]::Escape($Name) + '\]\s*?\r?\n(.*?)(?=^\[|\z)')
    $section.Groups[1].Value.Trim()
}
function Check-Uninstall([string]$Text, [string]$Description, [bool]$HasShortcutCleanup = $false) {
    $setup = Read-Section $Text 'Setup'
    if ($setup -notmatch ('(?m)^AppId=\{' + [regex]::Escape($identity) + '\r?$')) {
        throw "$Description uses an unexpected AppId."
    }
    if ($Text -match '(?m)^\[UninstallDelete\]\s*$') {
        throw "$Description has a custom uninstall deletion."
    }
    $events = [regex]::Matches($Text, '(?im)^\s*(function|procedure)\s+(InitializeUninstall|DeinitializeUninstall|CurUninstallStepChanged)\b')
    if ($HasShortcutCleanup) {
        if ($events.Count -ne 1 -or $events[0].Groups[2].Value -ne 'CurUninstallStepChanged') {
            throw "$Description has an unexpected custom uninstall event."
        }
    } elseif ($events.Count -ne 0) {
        throw "$Description has a custom uninstall event."
    }
    if ($Text -match '(?m)^\[(Dirs|Registry)\]\s*$') {
        throw "$Description installs extra directories or registry keys."
    }
    $out = @((Read-Section $Text 'Files') -split '\r?\n' |
        Where-Object { $_ -and $_ -notmatch '^\s*;' })
    if (-not $out.Count) { throw "$Description has no install-file manifest." }
    foreach ($line in $out) {
        if ($line -notmatch '^Source: .+; DestDir: "\{app\}(\\bin)?";') {
            throw "$Description installs files outside the program folder."
        }
    }
    $commands = @((Read-Section $Text 'UninstallRun') -split '\r?\n' |
        Where-Object { $_ -and $_ -notmatch '^\s*;' })
    $expected = 'Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -NonInteractive -ExecutionPolicy Bypass -File ""{app}\stop-own.ps1"""; Flags: runhidden; RunOnceId: "StopOwnProcesses"'
    if ($commands.Count -ne 1 -or $commands[0] -cne $expected) {
        throw "$Description starts an unexpected uninstall command."
    }
}

$current = Get-Content -LiteralPath $source -Raw
Check-Uninstall $current 'Current installer' $true
# Only the current installer ships the UI's pinned CRT and Skia license.
. (Join-Path $PSScriptRoot '..\tools-release\windows-crt.ps1')
$payload = @((Read-Section $current 'Files') -split '\r?\n' | Where-Object { $_ -match '^Source: ' })
if ($payload -match '[*?]') { throw 'Installer files must be named individually.' }
$uiFiles = @((Get-GrinSightCrtPins).Keys) + 'SKIA-LICENSE.txt'
$required = @($uiFiles | ForEach-Object { 'Source: "{#SourceDir}\' + $_ + '"; DestDir: "{app}"; Flags: ignoreversion' })
$installed = @($payload -match '(\.dll|SKIA-LICENSE\.txt)"')
if ($installed.Count -ne $required.Count -or (Compare-Object $installed $required -CaseSensitive)) {
    throw 'The installer must put the pinned CRT files and Skia license beside GrinSight.exe.'
}
if ($CurrentOnly -and $PriorInstallerFile) { throw 'Choose either CurrentOnly or PriorInstallerFile.' }
if ($CurrentOnly) {
    Write-Output 'Checking the current installer contract only.'
} elseif ($PriorInstallerFile) {
    Check-Uninstall (Get-Content -LiteralPath $PriorInstallerFile -Raw) 'Prior installer fixture'
} else {
    # The installers of these two commits of the earlier repository, kept as
    # files: this repository does not have the commits.
    foreach ($commit in @('f79cf84', '75f96de')) {
        $prior = Get-Content -LiteralPath (Join-Path $PSScriptRoot "prior\grinsight-$commit.iss") -Raw
        Check-Uninstall $prior $commit
    }
}

$setup = Read-Section $current 'Setup'
foreach ($rule in @('AppName=GrinSight', 'DefaultDirName={localappdata}\Programs\GrinSight Wallet',
    'DefaultGroupName=GrinSight Wallet', 'UsePreviousAppDir=no', 'UsePreviousGroup=no')) {
    if ($setup -notmatch ('(?m)^' + [regex]::Escape($rule) + '\r?$')) { throw "Missing $rule." }
}
$cleanup = Read-Section $current 'InstallDelete'
$removed = @($cleanup -split '\r?\n' | Where-Object { $_ -and $_ -notmatch '^\s*;' })
$expectedRemoved = @('fly-paycore-host','fly-chain','fly-mailbox','fly-onion','grinsight-board','grinsight-exchange') |
    ForEach-Object { 'Type: files; Name: "{app}\bin\' + $_ + '.exe"' }
if ($removed.Count -ne $expectedRemoved.Count -or (Compare-Object $removed $expectedRemoved)) {
    throw 'Unexpected in-place file deletion.'
}
$icons = Read-Section $current 'Icons'
if ($icons -notmatch 'Name: "\{group\}\\GrinSight";' -or
    $icons -notmatch 'Name: "\{autodesktop\}\\GrinSight";[^\r\n]*Check: CanCreateDesktopShortcut') {
    throw 'Shared desktop shortcut must have the ownership check.'
}
$marker = (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'grinsight-install.marker') -Raw).Trim()
if ($current -notmatch ("InstallMarkerText = '" + [regex]::Escape($marker) + "';")) {
    throw 'Installer ownership marker does not match the verifier.'
}
$code = Read-Section $current 'Code'
$prepare = $code.IndexOf('function PrepareToInstall(')
$retarget = $code.IndexOf('procedure RetargetPreviousDesktopShortcut(')
$retire = $code.IndexOf('procedure RetirePreviousUninstaller;')
$step = $code.IndexOf('procedure CurStepChanged(')
if ($prepare -lt 0 -or $retarget -le $prepare -or $retire -le $retarget -or $step -le $retire) {
    throw 'The normal install and old uninstaller retirement must be separate.'
}
$preflight = $code.Substring($prepare, $retarget - $prepare)
$shortcut = $code.Substring($retarget, $retire - $retarget)
$afterCommit = $code.Substring($retire, $step - $retire)
if ($preflight -match '\b(Exec|RenameFile|DeleteFile|DelTree|RegDeleteKeyIncludingSubkeys)\(' -or
    $preflight -notmatch 'if not CanInstallInto\(Destination, InPlace\) then' -or
    $afterCommit -notmatch 'if not SamePath\(RegisteredDir, PreparedDirectory\)' -or
    $afterCommit -notmatch 'if not RenameFile\(PreviousUninstaller, Retired\)' -or
    $afterCommit -match '\b(Exec|DeleteFile|DelTree|RegDeleteKeyIncludingSubkeys)\(') {
    throw 'Setup must preserve the old program while preparing and retire only its uninstaller after commit.'
}
if ($shortcut -notmatch 'not SamePath\(Shortcut.TargetPath, OldProgram\) or \(Shortcut.Arguments <> ''''\)' -or
    $shortcut -notmatch 'not PlainPath\(Link\) or \(GetSHA256OfFile\(Link\) <> Digest\)' -or
    $shortcut -notmatch 'RegWriteStringValue\(HKCU, PreviousSetupKey, ReceiptName, Stamp\)' -or
    $shortcut -notmatch 'MoveFileEx\(Staging, Link, MoveReplaceExisting or MoveWriteThrough\)' -or
    $afterCommit -notmatch 'RetargetPreviousDesktopShortcut\(PreviousDirectory, RegisteredDir, DesktopLink, DesktopLinkReceipt\)' -or
    $preflight -match 'RetargetPreviousDesktopShortcut\(') {
    throw 'Only the former registered program shortcut may be retargeted after commit.'
}
if ($code -notmatch 'MissingPath\(Destination\) or\s+\(DirExists\(Destination\) and \(InPlace or HasInstallMarker\(Destination\)\)\)' -or
    $code -notmatch 'MissingPath\(ExpandConstant\(''\{autodesktop\}\\GrinSight\.lnk''\)\)' -or
    $code -notmatch 'not CanInstallInto\(PreparedDirectory, PreparedInPlace\)') {
    throw 'The installer lost the destination or shortcut ownership check.'
}
$normalLaunch = 'Filename: "{app}\GrinSight.exe"; Description: "{cm:LaunchProgram,GrinSight}"; Flags: nowait postinstall skipifsilent'
$updateLaunch = 'Filename: "{app}\GrinSight.exe"; Flags: nowait skipifnotsilent; Check: IsUpdate'
$run = Read-Section $current 'Run'
if (-not $run.Contains($normalLaunch) -or -not $run.Contains($updateLaunch)) {
    throw 'The silent update and interactive installation must have separate launch rules.'
}
$inPlace = $preflight.IndexOf('if IsUpdate and (not InPlace) then')
if ($inPlace -lt 0 -or $code -notmatch "ParamStr\(Index\), '/UPDATE'") {
    throw 'The silent update may only install over the verified existing installation.'
}
$restart = $code.Substring($code.IndexOf('procedure DeinitializeSetup;'))
if ($code -notmatch 'if IsUpdate and ReadPreviousInstall\(OldDir, Uninstaller\) then\s+begin\s+UpdateDirectory := OldDir;' -or
    $code -notmatch 'if CurStep = ssDone then\s+begin\s+UpdateCompleted := True;\s+RetirePreviousUninstaller;' -or
    $restart -notmatch "if UpdateCompleted or \(UpdateDirectory = ''\) then" -or
    $restart -notmatch 'if not SamePath\(Previous, UpdateDirectory\) then' -or
    $restart -notmatch "Exec\(ProgramFile, '--update-failed', Previous, SW_SHOWNORMAL, ewNoWait, ResultCode\)") {
    throw 'A failed silent update must reopen only the previously verified installation.'
}
$cleanup = $code.Substring($code.IndexOf('procedure RemoveTransferredDesktopShortcut('))
if ($cleanup -notmatch 'SamePath\(ProgramDir, RemoveBackslashUnlessRoot\(RegisteredDir\)\) and HasInstallMarker\(ProgramDir\)' -or
    $cleanup -notmatch 'CurUninstallStep = usPostUninstall\) and\s+MissingPath\(AddBackslash\(ProgramDir\) \+ ''GrinSight\.exe''\) and not RegKeyExists\(HKCU, PreviousSetupKey\)' -or
    $cleanup -notmatch 'DesktopLinkStamp\(ProgramDir, GetSHA256OfFile\(Link\)\) = Stamp then\s+if not DeleteFile\(Link\)' -or
    $cleanup -notmatch 'RemoveTransferredDesktopShortcut\(ProgramDir, DesktopLink, UninstallDesktopLinkStamp\)' -or
    $cleanup -notmatch 'RemoveTransferredDesktopShortcut\(ProgramDir, LegacyDesktopLink, UninstallLegacyDesktopLinkStamp\)' -or
    [regex]::Matches($cleanup, '\bDeleteFile\(').Count -ne 1 -or
    $cleanup -match '\b(Exec|DelTree|RenameFile|RegDeleteKeyIncludingSubkeys)\(') {
    throw 'Uninstall must remove only unchanged shortcuts recorded for the installation being removed.'
}
# 0.5.3: a clean installation touches the data folders only when the owner
# chose it in an interactive setup; deleting asks once more, No by default.
$install = $code.Substring($step, $code.IndexOf('procedure DeinitializeSetup;') - $step)
if ($code -notmatch 'if WizardSilent or IsUpdate or \(OldDataPage = nil\) or \(OldDataPage.SelectedValueIndex = 0\) then\s+Exit;' -or
    $code -notmatch 'if \(not WizardSilent\) and \(not IsUpdate\) and \(Found <> ''''\) then' -or
    $code -notmatch 'MsgBox\(CustomMessage\(''OldDataDeleteWarning''\), mbCriticalError, MB_YESNO or MB_DEFBUTTON2\) = IDYES' -or
    $install -notmatch 'RaiseException\(CustomMessage\(''UnownedInstallDirectory''\)\);\s+\{[^}]*\}\s+if not CleanOldData then' -or
    [regex]::Matches($code, '\bCleanOldData\b').Count -ne 2) {
    throw 'A clean installation must be the owner''s interactive choice, made before any file.'
}
# The rollback guards of portable wallets are in the same data folder: the page
# and the delete warning say so in every language of the installer.
$languages = @([regex]::Matches((Read-Section $current 'Languages'), '(?m)^Name: "([a-z]+)";') | ForEach-Object { $_.Groups[1].Value })
if (!$languages.Count) { throw 'The installer has no languages.' }
$portable = @{ en = 'Portable GrinSight wallets'; ru = -join [char[]](0x41F,0x435,0x440,0x435,0x43D,0x43E,0x441,0x43D,0x44B,0x435) }
$texts = Read-Section (Get-Content -LiteralPath $source -Raw -Encoding UTF8) 'CustomMessages'
foreach ($language in $languages) {
    foreach ($message in 'OldDataSub', 'OldDataDeleteWarning') {
        $text = [regex]::Match($texts, '(?m)^' + $language + '\.' + $message + '=(.*)$').Groups[1].Value
        if (!$portable[$language] -or !$text.Contains($portable[$language])) {
            throw "$language.$message must warn about the portable wallets."
        }
    }
}
if ($CurrentOnly) {
    Write-Output 'PASS: current uninstall, installer ownership and silent update contracts.'
} else {
    Write-Output 'PASS: prior/current uninstall, installer ownership and silent update contracts.'
}
