; GrinSight: the Windows installer (Inno Setup 7.1.1). Built by run-installer.ps1:
;   ISCC.exe /DAppVersion=<the version from ui\app\src\lib.rs> /DSourceDir=<portable folder> /DExtraDir=<folder with README.txt and installed.txt>
;            /DOutDir=<folder> /DOutName=<file name without .exe> installer\grinsight.iss
; For one user, without administrator rights. The programs go to
; %LOCALAPPDATA%\Programs\GrinSight Wallet; the wallet is kept apart from them, in
; %LOCALAPPDATA%\GrinSight\data, and is never touched by installing,
; replacing or removing the program (the file installed.txt next to the
; program tells it so). In-app updating verifies the release signature first.
; 0.5.3: the one exception is a clean installation, which the owner chooses
; in an interactive setup on a page of its own: the old data folders are moved
; to an archive beside them, or deleted for good after a second warning. A
; silent setup and an update never show the page and never touch the data.

; PREPROCVER encodes major, minor, revision and build in successive bytes.
#if (PREPROCVER < EncodeVer(7,1,1)) || (PREPROCVER >= EncodeVer(7,1,2))
  #error GrinSight requires Inno Setup 7.1.1
#endif

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{5C098D7D-3200-4C3C-8D58-419A276DC6CF}
AppName=GrinSight
AppVersion={#AppVersion}
#ifdef NumericVersion
VersionInfoVersion={#NumericVersion}
#endif
VersionInfoTextVersion={#AppVersion}
VersionInfoProductTextVersion={#AppVersion}
AppVerName=GrinSight {#AppVersion}
AppPublisher=GrinSight
VersionInfoProductName=GrinSight
DefaultDirName={localappdata}\Programs\GrinSight Wallet
DefaultGroupName=GrinSight Wallet
UsePreviousAppDir=no
UsePreviousGroup=no
DisableProgramGroupPage=yes
AllowNoIcons=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutDir}
OutputBaseFilename={#OutName}
; the project's own mark: on the installer itself, on the shortcuts and in the
; list of installed programs (GrinSight.exe carries no icon of its own)
SetupIconFile=grinsight.ico
UninstallDisplayIcon={app}\grinsight.ico
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
; run-installer.ps1 defines this and the tool named grinsight when a certificate is given
#ifdef SignSetup
SignTool=grinsight
SignedUninstaller=yes
#endif

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"

[CustomMessages]
en.UnownedInstallDirectory=The selected folder is occupied or cannot be used by GrinSight. Choose another folder.
ru.UnownedInstallDirectory=Выбранная папка занята или недоступна GrinSight. Выберите другую папку.
en.OldDataCaption=Data of an earlier GrinSight
ru.OldDataCaption=Данные прежнего GrinSight
en.OldDataDescription=Wallets, settings, the chain cache and Tor are kept apart from the program.
ru.OldDataDescription=Кошельки, настройки, кэш блокчейна и Tor хранятся отдельно от программы.
en.OldDataSub=This computer already has GrinSight data:%n%1%n%nPortable GrinSight wallets on this computer also keep their protection against a rollback to an old copy here. After a clean installation they still open, but their unfinished payments will be locked.%n%nWhat should happen to it?
ru.OldDataSub=На этом компьютере уже есть данные GrinSight:%n%1%n%nПереносные кошельки GrinSight на этом компьютере тоже хранят здесь защиту от отката к старой копии. После чистой установки они откроются, но незавершённые платежи в них будут заблокированы.%n%nЧто с ними сделать?
en.OldDataKeep=Keep everything (ordinary installation)
ru.OldDataKeep=Оставить всё как есть (обычная установка)
en.OldDataArchive=Clean installation: move everything old to an archive folder beside it (wallets can be brought back)
ru.OldDataArchive=Чистая установка: убрать всё старое в папку-архив рядом (кошельки можно вернуть)
en.OldDataDelete=Clean installation: delete everything old for good, wallets too
ru.OldDataDelete=Чистая установка: удалить всё старое навсегда, вместе с кошельками
en.OldDataDeleteWarning=All GrinSight wallets on this computer will be deleted for good, with their settings and history. Their coins can then be brought back only with the 24 words of each wallet.%n%nPortable GrinSight wallets stay where they are, but lose their protection against a rollback to an old copy, and their unfinished payments will be locked.%n%nAre the words of every wallet written down? Delete everything?
ru.OldDataDeleteWarning=Все кошельки GrinSight на этом компьютере будут удалены навсегда вместе с настройками и историей. Монеты потом можно вернуть только по 24 словам каждого кошелька.%n%nПереносные кошельки GrinSight останутся на месте, но потеряют защиту от отката к старой копии, и незавершённые платежи в них будут заблокированы.%n%nСлова каждого кошелька записаны? Удалить всё?
en.OldDataBusy=The old GrinSight data is in use and was left as it was. Close GrinSight, a portable copy too, and run the setup again.
ru.OldDataBusy=Старые данные GrinSight заняты и остались как были. Закройте GrinSight, в том числе переносную копию, и запустите установку снова.
en.OldDataArchived=The old data was moved to:%n%1%n%nTo bring a wallet back, close GrinSight and move the folder back under its old name.
ru.OldDataArchived=Старые данные перенесены в:%n%1%n%nЧтобы вернуть кошелёк, закройте GrinSight и верните папке прежнее имя.
en.OldDataLeft=The old data was deleted, but some files could not be removed. Delete this folder yourself:%n%1
ru.OldDataLeft=Старые данные удалены, но часть файлов удалить не удалось. Удалите эту папку сами:%n%1
en.PreviousInstallInvalid=GrinSight could not verify the previous installer. Remove that installation from Windows Settings, then try again.
ru.PreviousInstallInvalid=GrinSight не удалось проверить прежний установщик. Удалите ту установку через «Параметры» Windows и повторите попытку.

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceDir}\GrinSight.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\msvcp140.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\vcruntime140.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\vcruntime140_1.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\bin\grinsight-host.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "{#SourceDir}\bin\grinsight-chain.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "{#SourceDir}\bin\grinsight-mailbox.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "{#SourceDir}\bin\grinsight-onion.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "{#SourceDir}\bin\grinsight-board.exe"; DestDir: "{app}\bin"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#SourceDir}\bin\grinsight-exchange.exe"; DestDir: "{app}\bin"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#SourceDir}\bin\lyrebird.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "{#SourceDir}\LICENSE-lyrebird.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\LICENSE-GPL-3.0.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\FONT-LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#SourceDir}\SKIA-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ExtraDir}\README.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ExtraDir}\SHA256SUMS.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ExtraDir}\installed.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "stop-own.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "grinsight-install.marker"; DestDir: "{app}"; Flags: ignoreversion
Source: "grinsight.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\GrinSight"; Filename: "{app}\GrinSight.exe"; IconFilename: "{app}\grinsight.ico"
Name: "{autodesktop}\GrinSight"; Filename: "{app}\GrinSight.exe"; IconFilename: "{app}\grinsight.ico"; Tasks: desktopicon; Check: CanCreateDesktopShortcut

[InstallDelete]
; A validated in-place update can still have the old helper names.
Type: files; Name: "{app}\bin\fly-paycore-host.exe"
Type: files; Name: "{app}\bin\fly-chain.exe"
Type: files; Name: "{app}\bin\fly-mailbox.exe"
Type: files; Name: "{app}\bin\fly-onion.exe"
Type: files; Name: "{app}\bin\grinsight-board.exe"
Type: files; Name: "{app}\bin\grinsight-exchange.exe"

[Run]
Filename: "{app}\GrinSight.exe"; Description: "{cm:LaunchProgram,GrinSight}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\GrinSight.exe"; Flags: nowait skipifnotsilent; Check: IsUpdate

[UninstallRun]
; The window, the wallet process and its helpers must not keep files of {app}
; open. Only processes that run from this very folder are stopped: another
; copy of the program (a portable one, say) is not touched. The wallet's
; journal is written so that a stopped process loses nothing.
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -NonInteractive -ExecutionPolicy Bypass -File ""{app}\stop-own.ps1"""; Flags: runhidden; RunOnceId: "StopOwnProcesses"

[Code]
const
  PreviousSetupKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{5C098D7D-3200-4C3C-8D58-419A276DC6CF}_is1';
  InstallMarker = 'grinsight-install.marker';
  InstallMarkerText = 'GrinSight installation v1 {5C098D7D-3200-4C3C-8D58-419A276DC6CF}';
  LegacyMarkerText = 'GrinSight was put here by its installer.';
  InvalidAttributes = $FFFFFFFF;
  ReparsePoint = $400;
  MoveReplaceExisting = $1;
  MoveWriteThrough = $8;
  DesktopLink = 'GrinSight.lnk';
  LegacyDesktopLink = 'GrinSight Light.lnk';
  DesktopLinkReceipt = 'GrinSightDesktopLinkSHA256';
  LegacyDesktopLinkReceipt = 'GrinSightLegacyDesktopLinkSHA256';

var
  PreparedDirectory: String;
  PreparedInPlace: Boolean;
  PreviousDirectory: String;
  PreviousUninstaller: String;
  UpdateDirectory: String;
  UpdateCompleted: Boolean;
  UninstallDesktopLinkStamp: String;
  UninstallLegacyDesktopLinkStamp: String;
  OldDataPage: TInputOptionWizardPage;
  OldDataNote: String;

function GetPathAttributes(const Path: String): Cardinal;
  external 'GetFileAttributesW@kernel32.dll stdcall';

function MoveFileEx(const Source, Destination: String; Flags: Cardinal): Boolean;
  external 'MoveFileExW@kernel32.dll stdcall setuponly';

function MissingPath(const Path: String): Boolean;
var
  Attributes, ErrorCode: Cardinal;
begin
  Attributes := GetPathAttributes(Path);
  ErrorCode := DLLGetLastError;
  Result := (Attributes = InvalidAttributes) and ((ErrorCode = 2) or (ErrorCode = 3));
end;

function PlainPath(const Path: String): Boolean;
var
  Item, Parent: String;
  Attributes, ErrorCode: Cardinal;
begin
  Result := False;
  if Length(Path) < 3 then
    Exit;
  if (Path[2] <> ':') or (Path[3] <> '\') then
    Exit;
  Item := Path;
  repeat
    Attributes := GetPathAttributes(Item);
    ErrorCode := DLLGetLastError;
    if Attributes = InvalidAttributes then
    begin
      if (ErrorCode <> 2) and (ErrorCode <> 3) then
        Exit;
    end
    else if (Attributes and ReparsePoint) <> 0 then
      Exit;
    Parent := ExtractFileDir(Item);
    if (Parent = '') or (Parent = Item) then
      Break;
    Item := Parent;
  until False;
  Result := True;
end;

function SamePath(const First, Second: String): Boolean;
begin
  Result := CompareText(First, Second) = 0;
end;

function OverlappingPaths(const First, Second: String): Boolean;
var
  FirstPrefix, SecondPrefix: String;
begin
  FirstPrefix := AddBackslash(First);
  SecondPrefix := AddBackslash(Second);
  Result := SamePath(Copy(FirstPrefix, 1, Length(SecondPrefix)), SecondPrefix) or
    SamePath(Copy(SecondPrefix, 1, Length(FirstPrefix)), FirstPrefix);
end;

function IsProgramPath(const Path: String): Boolean;
begin
  Result := False;
  if OverlappingPaths(Path, ExpandConstant('{localappdata}\GrinSight')) or
    OverlappingPaths(Path, ExpandConstant('{localappdata}\GrinSightLight')) or
    OverlappingPaths(Path, ExpandConstant('{userappdata}\GrinSight')) or
    OverlappingPaths(Path, ExpandConstant('{localappdata}\Programs\GrinSight')) then
    Exit;
  Result := PlainPath(Path);
end;

function ReadMarker(const Path: String; var Contents: AnsiString): Boolean;
var
  Size: Int64;
begin
  Result := False;
  if not PlainPath(Path) then
    Exit;
  if not FileSize64(Path, Size) then
    Exit;
  if (Size <= 0) or (Size > 512) then
    Exit;
  Result := LoadStringFromFile(Path, Contents);
end;

function HasInstallMarker(const Dir: String): Boolean;
var
  Contents: AnsiString;
begin
  Result := False;
  if ReadMarker(AddBackslash(Dir) + InstallMarker, Contents) then
    Result := Trim(Contents) = InstallMarkerText;
end;

function HasLegacyInstallMarker(const Dir: String): Boolean;
var
  Contents: AnsiString;
begin
  Result := False;
  if ReadMarker(AddBackslash(Dir) + 'installed.txt', Contents) then
    Result := (Copy(Contents, 1, Length(LegacyMarkerText) + 1) = LegacyMarkerText + #13) or
      (Copy(Contents, 1, Length(LegacyMarkerText) + 1) = LegacyMarkerText + #10);
end;

function ReadPreviousInstall(var OldDir, Uninstaller: String): Boolean;
var
  RegisteredDir, Command, Name: String;
  I: Integer;
begin
  Result := False;
  if not RegQueryStringValue(HKCU, PreviousSetupKey, 'Inno Setup: App Path', RegisteredDir) then
    Exit;
  if not RegQueryStringValue(HKCU, PreviousSetupKey, 'UninstallString', Command) then
    Exit;
  if not PlainPath(RegisteredDir) then
    Exit;
  OldDir := RemoveBackslashUnlessRoot(ExpandFileName(RegisteredDir));
  if not IsProgramPath(OldDir) then
    Exit;
  if not (HasInstallMarker(OldDir) or HasLegacyInstallMarker(OldDir)) then
    Exit;

  { Read an exact executable path. Never run arguments from the registry. }
  Command := Trim(Command);
  if Length(Command) < 2 then
    Exit;
  if Command[1] = '"' then
  begin
    if Command[Length(Command)] <> '"' then
      Exit;
    Command := Copy(Command, 2, Length(Command) - 2);
  end;
  Name := Lowercase(ExtractFileName(Command));
  if (Length(Name) <> 12) or (Copy(Name, 1, 5) <> 'unins') or
    (ExtractFileExt(Name) <> '.exe') then
    Exit;
  for I := 6 to 8 do
    if (Name[I] < '0') or (Name[I] > '9') then
      Exit;
  Uninstaller := AddBackslash(OldDir) + Name;
  if not SamePath(Uninstaller, Command) then
    Exit;
  if not PlainPath(Uninstaller) then
    Exit;
  Result := FileExists(Uninstaller);
end;

function CanCreateDesktopShortcut: Boolean;
begin
  Result := MissingPath(ExpandConstant('{autodesktop}\GrinSight.lnk'));
end;

function CanInstallInto(const Destination: String; InPlace: Boolean): Boolean;
begin
  Result := False;
  if not IsProgramPath(Destination) then
    Exit;
  if not PlainPath(AddBackslash(Destination) + 'bin') then
    Exit;
  Result := MissingPath(Destination) or
    (DirExists(Destination) and (InPlace or HasInstallMarker(Destination)));
end;

function IsUpdate: Boolean;
var
  Index: Integer;
begin
  Result := False;
  if not WizardSilent then
    Exit;
  for Index := 1 to ParamCount do
  begin
    if SamePath(ParamStr(Index), '/UPDATE') then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

{ 0.5.3: the data folders of the wallet, the current one and the one of
  versions before 0.4.8. A clean installation moves them aside. }
function OldDataRoot(const Name: String): String;
begin
  Result := AddBackslash(ExpandConstant('{localappdata}')) + Name;
end;

function OldDataList: String;
begin
  Result := '';
  if DirExists(OldDataRoot('GrinSight')) then
    Result := OldDataRoot('GrinSight');
  if DirExists(OldDataRoot('GrinSightLight')) then
  begin
    if Result <> '' then
      Result := Result + #13#10;
    Result := Result + OldDataRoot('GrinSightLight');
  end;
end;

{ Renaming fails while GrinSight keeps a file of the folder open, so a
  running wallet is never moved or deleted under its feet. }
function MoveOldDataAside(const Name, Stamp: String; var Moved: String): Boolean;
var
  Root, Target: String;
begin
  Result := True;
  Moved := '';
  Root := OldDataRoot(Name);
  if not DirExists(Root) then
    Exit;
  Result := False;
  if not PlainPath(Root) then
    Exit;
  Target := Root + '-old-' + Stamp;
  if not MissingPath(Target) then
    Exit;
  if not RenameFile(Root, Target) then
    Exit;
  Moved := Target;
  Result := True;
end;

{ What the owner chose on the page: 0 keep, 1 archive, 2 delete. Only an
  interactive setup that showed the page and was answered there. }
function CleanOldData: Boolean;
var
  Stamp, First, Second, Left: String;
begin
  Result := True;
  OldDataNote := '';
  if WizardSilent or IsUpdate or (OldDataPage = nil) or (OldDataPage.SelectedValueIndex = 0) then
    Exit;
  Stamp := GetDateTimeString('yyyymmdd-hhnnss', #0, #0);
  if not MoveOldDataAside('GrinSight', Stamp, First) then
  begin
    Result := False;
    Exit;
  end;
  if not MoveOldDataAside('GrinSightLight', Stamp, Second) then
  begin
    { all or nothing: the first folder goes back }
    if (First <> '') and not RenameFile(First, OldDataRoot('GrinSight')) then
      Log('Could not put the GrinSight data folder back: ' + First);
    Result := False;
    Exit;
  end;
  if OldDataPage.SelectedValueIndex = 1 then
  begin
    OldDataNote := First;
    if Second <> '' then
    begin
      if OldDataNote <> '' then
        OldDataNote := OldDataNote + #13#10;
      OldDataNote := OldDataNote + Second;
    end;
    if OldDataNote <> '' then
      OldDataNote := FmtMessage(CustomMessage('OldDataArchived'), [OldDataNote]);
    Exit;
  end;
  Left := '';
  if (First <> '') and PlainPath(First) then
    if not DelTree(First, True, True, True) then
      Left := First;
  if (Second <> '') and PlainPath(Second) then
    if not DelTree(Second, True, True, True) then
    begin
      if Left <> '' then
        Left := Left + #13#10;
      Left := Left + Second;
    end;
  if Left <> '' then
    OldDataNote := FmtMessage(CustomMessage('OldDataLeft'), [Left]);
end;

procedure InitializeWizard;
var
  OldDir, Uninstaller, Found: String;
begin
  if IsUpdate and ReadPreviousInstall(OldDir, Uninstaller) then
  begin
    UpdateDirectory := OldDir;
    WizardForm.DirEdit.Text := OldDir;
  end;
  { 0.5.3: a clean installation is offered only where old data exists }
  Found := OldDataList;
  if (not WizardSilent) and (not IsUpdate) and (Found <> '') then
  begin
    OldDataPage := CreateInputOptionPage(wpSelectDir, CustomMessage('OldDataCaption'),
      CustomMessage('OldDataDescription'), FmtMessage(CustomMessage('OldDataSub'), [Found]), True, False);
    OldDataPage.Add(CustomMessage('OldDataKeep'));
    OldDataPage.Add(CustomMessage('OldDataArchive'));
    OldDataPage.Add(CustomMessage('OldDataDelete'));
    OldDataPage.SelectedValueIndex := 0;
  end;
end;

function NextButtonClick(CurPageID: Integer): Boolean;
begin
  Result := True;
  if (OldDataPage <> nil) and (CurPageID = OldDataPage.ID) and (OldDataPage.SelectedValueIndex = 2) then
    Result := MsgBox(CustomMessage('OldDataDeleteWarning'), mbCriticalError, MB_YESNO or MB_DEFBUTTON2) = IDYES;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Destination, OldDir, Uninstaller: String;
  Previous, InPlace: Boolean;
begin
  PreparedDirectory := '';
  PreviousDirectory := '';
  PreviousUninstaller := '';
  Result := CustomMessage('UnownedInstallDirectory');
  Destination := RemoveBackslashUnlessRoot(ExpandFileName(WizardDirValue));
  if not IsProgramPath(Destination) then
    Exit;

  Previous := RegKeyExists(HKCU, PreviousSetupKey);
  InPlace := False;
  if Previous then
  begin
    if not ReadPreviousInstall(OldDir, Uninstaller) then
    begin
      Result := CustomMessage('PreviousInstallInvalid');
      Exit;
    end;
    InPlace := SamePath(Destination, OldDir);
    if (not InPlace) and OverlappingPaths(Destination, OldDir) then
      Exit;
  end;
  if IsUpdate and (not InPlace) then
    Exit;
  if not CanInstallInto(Destination, InPlace) then
    Exit;

  if Previous and (not InPlace) then
  begin
    PreviousDirectory := OldDir;
    PreviousUninstaller := Uninstaller;
  end;
  PreparedDirectory := Destination;
  PreparedInPlace := InPlace;
  Result := '';
end;

function DesktopLinkStamp(const ProgramDir, FileDigest: String): String;
begin
  Result := GetSHA256OfString(Lowercase(ProgramDir) + ':' + FileDigest);
end;

procedure RetargetPreviousDesktopShortcut(const OldDir, NewDir, LinkName, ReceiptName: String);
var
  Desktop, Link, Staging, Digest, Stamp, OldProgram, NewProgram: String;
  Size: Int64;
  Shell, Shortcut: Variant;
begin
  Desktop := ExpandConstant('{autodesktop}');
  Link := AddBackslash(Desktop) + LinkName;
  OldProgram := AddBackslash(OldDir) + 'GrinSight.exe';
  NewProgram := AddBackslash(NewDir) + 'GrinSight.exe';
  if not PlainPath(Link) or not FileSize64(Link, Size) or (Size <= 0) or (Size > 65536) or
    not PlainPath(OldProgram) or not FileExists(OldProgram) or
    not PlainPath(NewProgram) or not FileExists(NewProgram) then
    Exit;
  try
    Staging := GenerateUniqueName(Desktop, '.lnk');
    if not FileCopy(Link, Staging, True) then
      Exit;
    try
      Digest := GetSHA256OfFile(Staging);
      Shell := CreateOleObject('WScript.Shell');
      Shortcut := Shell.CreateShortcut(Staging);
      if not SamePath(Shortcut.TargetPath, OldProgram) or (Shortcut.Arguments <> '') then
        Exit;
      Shortcut.TargetPath := NewProgram;
      if SamePath(Shortcut.WorkingDirectory, OldDir) then
        Shortcut.WorkingDirectory := NewDir;
      if SamePath(Shortcut.IconLocation, AddBackslash(OldDir) + 'grinsight.ico,0') then
        Shortcut.IconLocation := AddBackslash(NewDir) + 'grinsight.ico,0';
      Shortcut.Save();
      if not PlainPath(Link) or (GetSHA256OfFile(Link) <> Digest) then
        Exit;
      { Record only this directory and the exact new bytes. If replacement
        fails, the receipt cannot match the previous shortcut. }
      Stamp := DesktopLinkStamp(NewDir, GetSHA256OfFile(Staging));
      if not RegWriteStringValue(HKCU, PreviousSetupKey, ReceiptName, Stamp) then
      begin
        Log('Could not record ownership of the transferred desktop shortcut.');
        Exit;
      end;
      if not MoveFileEx(Staging, Link, MoveReplaceExisting or MoveWriteThrough) then
        Log('Could not replace the previous GrinSight desktop shortcut.');
    finally
      if FileExists(Staging) then
        DeleteFile(Staging);
    end;
  except
    Log('Could not update the GrinSight desktop shortcut: ' + GetExceptionMessage);
  end;
end;

procedure RetirePreviousUninstaller;
var
  RegisteredDir, Uninstaller, Marker, Retired: String;
  Suffix: Integer;
begin
  if (PreviousDirectory = '') or (PreviousUninstaller = '') then
    Exit;
  if not ReadPreviousInstall(RegisteredDir, Uninstaller) then
    Exit;
  if not SamePath(RegisteredDir, PreparedDirectory) or
    OverlappingPaths(RegisteredDir, PreviousDirectory) then
    Exit;
  if not IsProgramPath(PreviousDirectory) or not PlainPath(PreviousUninstaller) or
    not FileExists(PreviousUninstaller) then
    Exit;
  if not HasInstallMarker(PreviousDirectory) then
  begin
    if not HasLegacyInstallMarker(PreviousDirectory) then
      Exit;
    { A 0.4.7A directory can be selected again after the new setup succeeds. }
    Marker := AddBackslash(PreviousDirectory) + InstallMarker;
    if MissingPath(Marker) then
      if not FileCopy(AddBackslash(RegisteredDir) + InstallMarker, Marker, True) then
        Log('Could not mark the retained GrinSight program directory.');
  end;

  RetargetPreviousDesktopShortcut(PreviousDirectory, RegisteredDir, DesktopLink, DesktopLinkReceipt);
  RetargetPreviousDesktopShortcut(PreviousDirectory, RegisteredDir, LegacyDesktopLink, LegacyDesktopLinkReceipt);

  { Both uninstallers share an AppId, Start Menu links and the registry key.
    Keep old binaries as a fallback, but never run the old uninstaller. }
  for Suffix := 1 to 100 do
  begin
    Retired := PreviousUninstaller + '.retired-' + IntToStr(Suffix);
    if MissingPath(Retired) then
    begin
      if not RenameFile(PreviousUninstaller, Retired) then
        Log('Could not retire the previous GrinSight uninstaller.');
      Exit;
    end;
  end;
  Log('Could not find a free name for the retired GrinSight uninstaller.');
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssDone then
  begin
    UpdateCompleted := True;
    RetirePreviousUninstaller;
    if (OldDataNote <> '') and not WizardSilent then
      MsgBox(OldDataNote, mbInformation, MB_OK);
  end;
  if CurStep = ssInstall then
  begin
    { Restart Manager may have waited for the user after preparation. }
    if (PreparedDirectory = '') or
      (not CanInstallInto(PreparedDirectory, PreparedInPlace)) then
      RaiseException(CustomMessage('UnownedInstallDirectory'));
    { 0.5.3: the clean installation chosen on its page, before any file }
    if not CleanOldData then
      RaiseException(CustomMessage('OldDataBusy'));
  end;
end;

procedure DeinitializeSetup;
var
  Previous, Uninstaller, ProgramFile: String;
  ResultCode: Integer;
begin
  if UpdateCompleted or (UpdateDirectory = '') then
    Exit;
  { A failed silent update leaves the previous app available to reopen. }
  if not ReadPreviousInstall(Previous, Uninstaller) then
    Exit;
  if not SamePath(Previous, UpdateDirectory) then
    Exit;
  ProgramFile := AddBackslash(Previous) + 'GrinSight.exe';
  if PlainPath(ProgramFile) and FileExists(ProgramFile) then
  begin
    if not Exec(ProgramFile, '--update-failed', Previous, SW_SHOWNORMAL, ewNoWait, ResultCode) then
      Log('Could not reopen GrinSight after a failed update.');
  end;
end;

procedure RemoveTransferredDesktopShortcut(const ProgramDir, LinkName, Stamp: String);
var
  Link: String;
  Size: Int64;
begin
  if Length(Stamp) <> 64 then
    Exit;
  Link := AddBackslash(ExpandConstant('{autodesktop}')) + LinkName;
  if not PlainPath(Link) or not FileSize64(Link, Size) or (Size <= 0) or (Size > 65536) then
    Exit;
  try
    if DesktopLinkStamp(ProgramDir, GetSHA256OfFile(Link)) = Stamp then
      if not DeleteFile(Link) then
        Log('Could not remove the unchanged transferred desktop shortcut.');
  except
    Log('Could not verify the transferred desktop shortcut: ' + GetExceptionMessage);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  ProgramDir, RegisteredDir: String;
begin
  ProgramDir := RemoveBackslashUnlessRoot(ExpandConstant('{app}'));
  if CurUninstallStep = usUninstall then
  begin
    { The registration is removed during normal uninstallation. Capture it
      only for the installation currently registered in Windows. }
    if RegQueryStringValue(HKCU, PreviousSetupKey, 'Inno Setup: App Path', RegisteredDir) and
      SamePath(ProgramDir, RemoveBackslashUnlessRoot(RegisteredDir)) and HasInstallMarker(ProgramDir) then
    begin
      RegQueryStringValue(HKCU, PreviousSetupKey, DesktopLinkReceipt, UninstallDesktopLinkStamp);
      RegQueryStringValue(HKCU, PreviousSetupKey, LegacyDesktopLinkReceipt, UninstallLegacyDesktopLinkStamp);
    end;
  end;
  if (CurUninstallStep = usPostUninstall) and
    MissingPath(AddBackslash(ProgramDir) + 'GrinSight.exe') and not RegKeyExists(HKCU, PreviousSetupKey) then
  begin
    RemoveTransferredDesktopShortcut(ProgramDir, DesktopLink, UninstallDesktopLinkStamp);
    RemoveTransferredDesktopShortcut(ProgramDir, LegacyDesktopLink, UninstallLegacyDesktopLinkStamp);
  end;
end;
