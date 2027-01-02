; Furl: the app, the command line tool, 7-Zip's library, and Furl Backup for those who want it, installed for everybody who uses the PC. build.ps1 compiles this.
;
; Versions 1.0 and 1.1 were installed for one user, in AppData, with the same AppId. The app moves away from such a copy when
; it is asked to, and tells what that had switched on (crates\furl-app\src\shell\old_copy.rs). So updates from there end up
; here, and settings stay where they are, in the user's profile.
;
; The AppId is permanent: another one would install a second copy beside the first. The app knows it as well
; (crates\furl-app\src\update\installer.rs).
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\dist\Furl"
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif
#define ExeName "FurlApp.exe"
; installer\test.ps1 tries all this out beside the real one: with another name and AppId, and other places in the registry.
; Test is a folder for what it needs.
#ifdef Test
  #define AppName "Furl Test"
  #define Id "{7D0C2F55-9A0B-4C57-A9A4-5B1F0B6E1F01}"
  #define EnvironmentKey "Software\FurlTest\Environment"
  ; where Windows lists the old copy, and the name of its folder
  #define OldCopy " ""Software\Microsoft\Windows\CurrentVersion\Uninstall\" + Id + "_is1"" """ + AppName + """"
  #define More " --below Software\FurlTest --settings """ + Test + "\settings.json"""
  ; what the others write into those is not for the app that is started after an update
  #define ForApp " --below Software\FurlTest --settings """ + Test + "\app.json"""
  #define Package Test + "\Furl.msix"
#else
  #define AppName "Furl"
  #define Id "{E6A8C772-4A80-4EC4-AA5F-BCE8049E0667}"
  #define EnvironmentKey "SYSTEM\CurrentControlSet\Control\Session Manager\Environment"
  #define OldCopy ""
  #define More ""
  #define ForApp ""
  #define Package SourceDir + "\Furl.msix"
#endif
#ifdef Test
  #define CloseBackup ""
  #define BoxOfBackup ""
#else
  #define CloseBackup ",FurlBackup.exe"
  #define BoxOfBackup " + ',' + Box('backup', BackupWasThere) + ',' + Box('backup\icon', FileExists(BackupIcon))"
#endif

[Setup]
AppId={{#Id}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=rockenrooster
AppPublisherURL=https://github.com/rockenrooster/Furl
AppSupportURL=https://github.com/rockenrooster/Furl/issues
AppUpdatesURL=https://github.com/rockenrooster/Furl/releases
DefaultDirName={autopf}\{#AppName}
DisableProgramGroupPage=yes
DisableDirPage=auto
OutputDir={#OutputDir}
OutputBaseFilename=Furl-Setup
SetupIconFile=..\assets\furl.ico
UninstallDisplayIcon={app}\{#ExeName}
UninstallDisplayName={#AppName}
Compression=lzma2/ultra64
SolidCompression=yes
; light or dark, as Windows is
WizardStyle=modern dynamic
WizardSmallImageFile=..\assets\furl.png
PrivilegesRequired=admin
; what lies in the profile is only looked at for the user who starts this
UsedUserAreasWarning=no
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
ChangesEnvironment=yes
; the boxes show how things stand, not how they were chosen some time
UsePreviousTasks=no
CloseApplications=yes
CloseApplicationsFilter={#ExeName},furl.exe{#CloseBackup}
RestartApplications=no
VersionInfoVersion={#AppVersion}
VersionInfoCompany=rockenrooster
VersionInfoDescription={#AppName} Setup
VersionInfoProductName={#AppName}
VersionInfoProductVersion={#AppVersion}

[Tasks]
Name: "menu"; Description: "Add Furl to the right-click menu of files, folders and archives"; GroupDescription: "Explorer:"
Name: "open"; Description: "Open .furl files with Furl"; GroupDescription: "Explorer:"
Name: "others"; Description: "Offer Furl for ZIP, 7z, RAR and other archive formats"; GroupDescription: "Explorer:"
Name: "path"; Description: "Add the furl command to PATH"; GroupDescription: "More:"
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "More:"; Flags: unchecked
#ifndef Test
; it runs in the background all the time, so nobody gets it who hasn't asked for it
Name: "backup"; Description: "Install Furl Backup, which backs up this PC on a schedule"; GroupDescription: "Backups:"; Flags: unchecked checkablealone
; gets its tick along with the one above
Name: "backup\icon"; Description: "Create a desktop shortcut for Furl Backup"; GroupDescription: "Backups:"; Flags: unchecked
#endif

[Files]
Source: "{#SourceDir}\FurlApp.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\furl.exe"; DestDir: "{app}"; Flags: ignoreversion
; both programs once more, for processors without AVX2. It is there on every PC: a disk can move to another one.
Source: "{#SourceDir}\FurlNoAVX2.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\Furl.sfx"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\7z.dll"; DestDir: "{app}"; Flags: ignoreversion
; for the right-click menu that only Windows 11 has. The app adds the package to Windows, and the settings of Windows show the picture.
Source: "{#SourceDir}\FurlMenu.dll"; DestDir: "{app}"; Flags: ignoreversion; MinVersion: 10.0.22000; BeforeInstall: MakeRoomForLibrary
Source: "{#Package}"; DestDir: "{app}"; Flags: ignoreversion; MinVersion: 10.0.22000
Source: "..\assets\furl.png"; DestDir: "{app}"; DestName: "Furl.png"; Flags: ignoreversion; MinVersion: 10.0.22000
#ifndef Test
Source: "{#SourceDir}\FurlBackup.exe"; DestDir: "{code:BackupFolder}"; Flags: ignoreversion; Check: WantsBackup
Source: "{#SourceDir}\FurlNoAVX2.dll"; DestDir: "{code:BackupFolder}"; Flags: ignoreversion; Check: WantsBackupElsewhere
#endif
Source: "{#SourceDir}\7-Zip License.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\License.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\Third-party notices.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#ExeName}"
#ifndef Test
Name: "{autoprograms}\Furl Backup"; Filename: "{code:BackupFolder}\FurlBackup.exe"; Check: WantsBackup
#endif

#ifndef Test
[Registry]
Root: HKLM; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\{#ExeName}"; ValueType: string; ValueName: ""; ValueData: "{app}\{#ExeName}"; Flags: uninsdeletekey
Root: HKLM; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\{#ExeName}"; ValueType: string; ValueName: "Path"; ValueData: "{app}"; Flags: uninsdeletekey

[Run]
Filename: "{app}\{#ExeName}"; Description: "Start {#AppName}"; Flags: nowait postinstall skipifsilent runasoriginaluser
Filename: "{code:BackupFolder}\FurlBackup.exe"; Description: "Open Furl Backup"; Flags: nowait postinstall skipifsilent runasoriginaluser; Tasks: backup
Filename: "ms-settings:defaultapps?registeredAppMachine={#AppName}"; Description: "Choose which archive types open with Furl in Windows Settings"; Flags: shellexec nowait postinstall skipifsilent unchecked runasoriginaluser; Tasks: open
#endif

[UninstallRun]
#ifndef Test
; its services; backups and settings stay
Filename: "{code:BackupFolder}\FurlBackup.exe"; Parameters: "--remove"; Flags: runhidden waituntilterminated skipifdoesntexist; RunOnceId: "Backup"
#endif
; closes the app and takes away what it has written for Explorer
Filename: "{app}\{#ExeName}"; Parameters: "--clean-up{#StringChange(More, '"', '""')}"; Flags: runhidden waituntilterminated; RunOnceId: "Explorer"

[UninstallDelete]
Type: files; Name: "{autodesktop}\{#AppName}.lnk"
Type: files; Name: "{app}\FurlMenu.*.old"
#ifndef Test
Type: files; Name: "{autodesktop}\Furl Backup.lnk"
Type: filesandordirs; Name: "{localappdata}\{#AppName}\Updates"
#endif

[Code]
const
  // where Windows lists us, by the AppId
  Entry = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#Id}_is1';
  // what the app answers, added up; see crates\furl-app\src\shell\old_copy.rs
  OpensOwn = 2;
  InMenu = 4;
  ForOthers = 8;
  OnPath = 16;
  OnDesktop = 32;

var
  // where Furl is, or empty if it is not there yet
  Before: String;
  // about a copy of the user in AppData, 0 if there was none
  Old: Integer;
  BoxesSet: Boolean;

// Whether the Furl that is there does not run on this PC: up to 1.6.1 no Furl did on Windows 10 before version 2004, or on a processor without AVX2. Such a copy has added nothing to Windows, and whatever
// it is asked for, it only shows a message. The tool says so without one, and ends with 2.
function CouldNeverRun(const Folder: String): Boolean;
var
  Code: Integer;
begin
  Result := False;
  try
    if Exec(AddBackslash(Folder) + 'furl.exe', '--version', '', SW_HIDE, ewWaitUntilTerminated, Code) then
      Result := Code = 2;
  except
    Log('It cannot be asked whether it runs here: ' + GetExceptionMessage);
  end;
end;

function InitializeSetup: Boolean;
begin
  if not RegQueryStringValue(HKLM, Entry, 'InstallLocation', Before) then
    Before := '';
  // then this is as if it was installed for the first time
  if Before <> '' then
    if CouldNeverRun(Before) then
      Before := '';
  Result := True;
end;

function WasThere: Boolean;
begin
  Result := (Before <> '') or (Old <> 0);
end;

// Whether the app has started this to update itself (crates\furl-app\src\update\installer.rs).
function IsUpdate: Boolean;
begin
  Result := WizardSilent and WasThere and (Pos('/VERYSILENT', Uppercase(GetCmdTail)) = 0);
end;

// Somebody has chosen Furl Backup in the settings of Furl, which has started this to add it (crates\furl-app\src\update\installer.rs). Everything else stays as it is, as with an update.
function AddsBackup: Boolean;
begin
  Result := Pos('/ADDBACKUP', Uppercase(GetCmdTail)) > 0;
end;

// Whether somebody has said what he wants. An update does not ask, so it leaves everything as it is.
function SomebodyChose: Boolean;
begin
  Result := not WizardSilent or (ExpandConstant('{param:TASKS|?}') <> '?');
end;

#ifndef Test
// ---- Furl Backup

const
  // what --install ends with, see crates\furl-backup-app\src\windows.rs
  ProgramNotSafe = $20000001;
  SettingsNotSafe = $20000002;
  // what --remove ends with if its services are gone from Windows, but one of them still runs
  StillRuns = $20000003;

var
  // the program of the service, if it was there before
  BackupBefore: String;
  // it was stopped, and has not been started again
  BackupStopped: Boolean;
  // what --install has ended with, for Furl, which tells people
  BackupCode: Integer;

// Its service can do everything on this PC. So it only lies where nobody but administrators can put another program in its place, wherever people want to have Furl.
function BackupIsElsewhere: Boolean;
var
  Programs: String;
begin
  Programs := Lowercase(AddBackslash(ExpandConstant('{commonpf}')));
  Result := Pos(Programs, Lowercase(ExpandFileName(AddBackslash(ExpandConstant('{app}'))))) <> 1;
end;

function BackupFolder(Param: String): String;
begin
  if BackupIsElsewhere then
    Result := ExpandConstant('{commonpf}\Furl Backup')
  else
    Result := ExpandConstant('{app}');
end;

function BackupExe: String;
begin
  Result := AddBackslash(BackupFolder('')) + 'FurlBackup.exe';
end;

// Where Windows starts it from now: "C:\...\FurlBackup.exe" --service
function ProgramOfService: String;
var
  Line: String;
begin
  Result := '';
  if RegQueryStringValue(HKLM, 'SYSTEM\CurrentControlSet\Services\FurlBackup', 'ImagePath', Line) then
    if Copy(Line, 1, 1) = '"' then
    begin
      Delete(Line, 1, 1);
      Result := Copy(Line, 1, Pos('"', Line) - 1);
    end;
end;

// Its service says so, wherever the files lie.
function BackupWasThere: Boolean;
begin
  Result := RegKeyExists(HKLM, 'SYSTEM\CurrentControlSet\Services\FurlBackup');
end;

function WantsBackup: Boolean;
begin
  if SomebodyChose then
    Result := WizardIsTaskSelected('backup')
  else
    Result := BackupWasThere or AddsBackup;
end;

function WantsBackupElsewhere: Boolean;
begin
  Result := WantsBackup and BackupIsElsewhere;
end;

// Without a window. Returns what it ends with, and that is 0 if all is well.
function AskBackup(const App, Word: String): Integer;
begin
  Result := -1;
  if not FileExists(App) then
    exit;
  try
    if not Exec(App, Word, '', SW_HIDE, ewWaitUntilTerminated, Result) then
      Result := -1;
  except
    Log(GetExceptionMessage);
    Result := -1;
  end;
  Log(App + ' ' + Word + ': ' + IntToStr(Result));
end;

// Its services use the files that are replaced now. A backup that is going on breaks off, and begins again later.
// The icon beside the clock goes as well, for everybody who is signed in, and the service brings it back after --install.
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  BackupBefore := ProgramOfService;
  if FileExists(BackupBefore) then
  begin
    BackupStopped := True;
    if AskBackup(BackupBefore, '--stop') <> 0 then
      Result := 'Furl Backup is still running and couldn''t be stopped. Restart your PC, then run Setup again.';
  end;
end;

// However Setup ends: if it has stopped the backups and broken off then, they go on.
procedure DeinitializeSetup;
begin
  if BackupStopped then
    AskBackup(ProgramOfService, '--install');
end;

procedure RemoveBackup(const App: String);
begin
  if FileExists(App) and not DeleteFile(App) then
    try
      RestartReplace(App, '');
    except
      Log(GetExceptionMessage);
    end;
  // in a folder of its own
  if CompareText(RemoveBackslashUnlessRoot(ExtractFilePath(App)), ExpandConstant('{commonpf}\Furl Backup')) = 0 then
  begin
    DeleteFile(ExpandConstant('{commonpf}\Furl Backup\FurlNoAVX2.dll'));
    RemoveDir(ExpandConstant('{commonpf}\Furl Backup'));
  end;
end;

function BackupIcon: String;
begin
  Result := ExpandConstant('{autodesktop}\Furl Backup.lnk');
end;

// An update leaves it alone: somebody may have deleted it. But one that is there has to lead to where the program is now.
procedure SetBackupIcon;
var
  Add: Boolean;
begin
  if SomebodyChose then
    Add := WizardIsTaskSelected('backup\icon')
  else
    Add := FileExists(BackupIcon);
  if Add then
    CreateShellLink(BackupIcon, '', BackupExe, '', ExtractFilePath(BackupExe), '', 0, SW_SHOWNORMAL)
  else if FileExists(BackupIcon) then
    DeleteFile(BackupIcon);
end;

procedure SetBackup;
var
  Code: Integer;
  Why: String;
begin
  if WantsBackup then
  begin
    SetBackupIcon;
    Code := AskBackup(BackupExe, '--install');
    BackupCode := Code;
    case Code of
      0: Why := '';
      ProgramNotSafe: Why := 'People without administrator rights can change the folder ' + BackupFolder('') + ', so they could put another program in the place of Furl Backup. Ask whoever looks after this PC to correct the permissions of this folder, then run Setup again.';
      SettingsNotSafe: Why := 'Somebody without administrator rights has made the folder ' + ExpandConstant('{commonappdata}\Furl Backup') + ' or put files into it. Rename this folder, then run Setup again. If Furl Backup has worked here before, set up your backups again with new names.';
    else
      Why := 'Restart your PC and run Setup again to fix that.';
    end;
    if Why <> '' then
      SuppressibleMsgBox('Furl is installed, but Furl Backup didn''t start. ' + Why, mbError, MB_OK, IDOK)
    else
    begin
      BackupStopped := False;
      // it was in the other place before
      if (BackupBefore <> '') and (CompareText(BackupBefore, BackupExe) <> 0) then
        RemoveBackup(BackupBefore);
    end;
  end
  else if FileExists(BackupBefore) then
  begin
    // The box was cleared. As long as Windows still has one of the services, the program stays, and goes on at the end.
    Code := AskBackup(BackupBefore, '--remove');
    if (Code = 0) or (Code = StillRuns) then
    begin
      BackupStopped := False;
      RemoveBackup(BackupBefore);
      DeleteFile(ExpandConstant('{autoprograms}\Furl Backup.lnk'));
      DeleteFile(BackupIcon);
      if Code = StillRuns then
        SuppressibleMsgBox('Furl is installed and Furl Backup is removed, but part of it is still running. Restart your PC to end it. Your backups stay where they are.', mbInformation, MB_OK, IDOK);
    end
    else
      SuppressibleMsgBox('Furl is installed, but Windows couldn''t remove Furl Backup, so your backups go on. To remove Furl Backup, restart your PC, run Setup again and clear its box.', mbError, MB_OK, IDOK);
  end;
end;
#endif

function DesktopIcon: String;
begin
  Result := ExpandConstant('{autodesktop}\{#AppName}.lnk');
end;

// Runs the app without a window. Returns what it answers.
function Ask(const App, Arguments: String; const AsUser: Boolean): Integer;
var
  Started: Boolean;
begin
  Result := 0;
  try
    if AsUser then
      Started := ExecAsOriginalUser(App, Arguments + '{#More}', '', SW_HIDE, ewWaitUntilTerminated, Result)
    else
      Started := Exec(App, Arguments + '{#More}', '', SW_HIDE, ewWaitUntilTerminated, Result);
    if not Started then
      Result := 0;
  except
    Result := 0;
  end;
  Log(Arguments + ': ' + IntToStr(Result));
end;

// ---- PATH

function IsOurs(const Part: String): Boolean;
begin
  Result := CompareText(RemoveBackslashUnlessRoot(Part), ExpandConstant('{app}')) = 0;
end;

// PATH without our folder, everything else exactly as it is. Found: whether we were in there.
function WithoutUs(const Path: String; var Found: Boolean): String;
var
  Rest, Part: String;
  P: Integer;
begin
  Result := '';
  Found := False;
  Rest := Path;
  while Rest <> '' do
  begin
    P := Pos(';', Rest);
    if P = 0 then
      P := Length(Rest);
    Part := Copy(Rest, 1, P);
    Delete(Rest, 1, P);
    P := Length(Part);
    if Part[P] = ';' then
      P := P - 1;
    if IsOurs(Copy(Part, 1, P)) then
      Found := True
    else
      Result := Result + Part;
  end;
end;

function IsInPath: Boolean;
var
  Path: String;
begin
  Result := False;
  if RegQueryStringValue(HKLM, '{#EnvironmentKey}', 'Path', Path) then
    WithoutUs(Path, Result);
end;

// Nothing is written when there is nothing to change, or when what is there cannot be read.
procedure SetPath(const Add: Boolean);
var
  Path, Rest: String;
  Found: Boolean;
begin
  if not RegQueryStringValue(HKLM, '{#EnvironmentKey}', 'Path', Path) then
    exit;
  Rest := WithoutUs(Path, Found);
  if Found = Add then
    exit;
  if Add then
  begin
    Rest := Path;
    if (Rest <> '') and (Rest[Length(Rest)] <> ';') then
      Rest := Rest + ';';
    Rest := Rest + ExpandConstant('{app}');
  end;
  RegWriteExpandStringValue(HKLM, '{#EnvironmentKey}', 'Path', Rest);
end;

procedure SetDesktopIcon(const Add: Boolean);
begin
  if Add then
    CreateShellLink(DesktopIcon, '', ExpandConstant('{app}\{#ExeName}'), '', ExpandConstant('{app}'), '', 0, SW_SHOWNORMAL)
  else if FileExists(DesktopIcon) then
    DeleteFile(DesktopIcon);
end;

// ---- the library for the menu of Windows 11

// Explorer may keep it for minutes after a right click, and nobody can write to it or delete it for so long. But it can have another name. Windows deletes that
// one when it starts the next time.
procedure MakeRoomForLibrary;
var
  Library, Old: String;
begin
  Library := ExpandConstant('{app}\FurlMenu.dll');
  if not FileExists(Library) or DeleteFile(Library) then
    exit;
  Old := ExpandConstant('{app}\FurlMenu.') + GetDateTimeString('yyyymmddhhnnss', #0, #0) + '.old';
  if RenameFile(Library, Old) then
    try
      RestartReplace(Old, '');
    except
      Log(GetExceptionMessage);
    end;
end;

// ---- boxes and steps

function Box(const Name: String; const On: Boolean): String;
begin
  Result := Name;
  if not On then
    Result := '!' + Name;
end;

// Where Furl is installed already the boxes show how things stand.
procedure CurPageChanged(CurPageID: Integer);
var
  State: Integer;
begin
  if (CurPageID <> wpSelectTasks) or WizardSilent or BoxesSet or (Before = '') then
    exit;
  BoxesSet := True;
  State := Ask(AddBackslash(Before) + '{#ExeName}', '--state', False);
  WizardSelectTasks(Box('menu', State and InMenu <> 0) + ',' + Box('open', State and OpensOwn <> 0) + ',' +
    Box('others', State and ForOthers <> 0) + ',' + Box('path', IsInPath) + ',' + Box('desktopicon', FileExists(DesktopIcon)){#BoxOfBackup});
end;

function Wish(const Open, Menu, Others: Boolean): String;
begin
  Result := '';
  if Open then
    Result := Result + ',open';
  if Menu then
    Result := Result + ',menu';
  if Others then
    Result := Result + ',others';
  Delete(Result, 1, 1);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  App, Wanted, Added: String;
  Code: Integer;
begin
  if CurStep <> ssPostInstall then
    exit;
  App := ExpandConstant('{app}\{#ExeName}');
  WizardForm.StatusLabel.Caption := 'Adding Furl to Windows...';
  Old := Ask(App, '--leave-old-copy{#OldCopy}', True);
  if SomebodyChose or not WasThere then
  begin
    Wanted := Wish(WizardIsTaskSelected('open'), WizardIsTaskSelected('menu'), WizardIsTaskSelected('others'));
    SetPath(WizardIsTaskSelected('path'));
    SetDesktopIcon(WizardIsTaskSelected('desktopicon'));
  end
  else if Before <> '' then
    Wanted := 'keep'
  else
  begin
    // as the old copy had it; only that its own files open with it was no matter of course there
    Wanted := Wish(True, Old and InMenu <> 0, Old and ForOthers <> 0);
    SetPath(Old and OnPath <> 0);
    SetDesktopIcon(Old and OnDesktop <> 0);
  end;
  Ask(App, '--register "' + Wanted + '"', False);
#ifndef Test
  SetBackup;
#endif
  // It opens again. An entry of [Run] would be too early: Setup looks at those before it comes here, and only here it
  // turns out whether there was an old copy.
  Added := '';
#ifndef Test
  if AddsBackup then
  begin
    // the app only reads digits
    if BackupCode < 0 then
      BackupCode := 1;
    Added := ' --backup ' + IntToStr(BackupCode);
  end;
#endif
  if IsUpdate then
    try
      ExecAsOriginalUser(App, '--updated' + Added + '{#ForApp}', '', SW_SHOWNORMAL, ewNoWait, Code);
    except
      Log('The app did not open again: ' + GetExceptionMessage);
    end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    SetPath(False);
end;
