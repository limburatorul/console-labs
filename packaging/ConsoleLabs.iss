; Inno Setup script for Console Labs. Build it through build-release.ps1, which builds the program first and passes the
; version in.

#define AppName "Console Labs"
#define AppExe "ConsoleLabs.exe"
#define Terminal "{4D0C9E52-8B7A-4F3E-A1D6-2C95E07B83F4}"

#ifndef AppVersion
  #define AppVersion "1.0.0"
#endif

[Setup]
; Never change AppId: it is what ties an update to the installation it replaces.
AppId={{8E1F6D27-4B39-4C5A-9E02-7A6D13C8B5F1}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=Protagonist Labs
AppPublisherURL=https://github.com/limburatorul/console-labs
AppCopyright=Copyright (c) 2026 Protagonist Labs
VersionInfoVersion={#AppVersion}

PrivilegesRequired=admin
DefaultDirName={autopf}\ProtagonistLabs\{#AppName}
DisableProgramGroupPage=yes
DisableDirPage=auto
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
UsedUserAreasWarning=no
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.22000

; Open windows are closed, with the shells in them: Setup asks first, and the program asks before it updates itself.
CloseApplications=force
; Only the program itself: its OpenConsole.exe ends with it, and Windows fails to close what is already closing.
CloseApplicationsFilter={#AppExe}
RestartApplications=no

OutputDir=..\target\dist
OutputBaseFilename=ConsoleLabs-{#AppVersion}-setup
SetupIconFile=..\assets\console.ico
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
#ifdef Signed
SignTool=certum
SignedUninstaller=yes
#endif

[Languages]
; The program is in English only for now; Setup speaks the same.
Name: "en"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "folders"; Description: "Add ""Open in {#AppName}"" to the menu of folders"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "..\target\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\conpty.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\OpenConsole.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\dist\THIRD-PARTY.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
; "terminal" is what people type to find one
Name: "{autoprograms}\Terminal ({#AppName})"; Filename: "{app}\{#AppExe}"
Name: "{autodesktop}\Terminal ({#AppName})"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon
; for [Run] below: explorer.exe opens a shortcut, but gives a program no arguments
Name: "{app}\Drop-down"; Filename: "{app}\{#AppExe}"; Parameters: "--drop-down"

[Registry]
; How Windows finds the program when it is the default terminal (src\handoff.rs); its menu makes it that.
Root: HKLM; Subkey: "Software\Classes\CLSID\{{#Terminal}"; ValueType: string; ValueData: "{#AppName}"; Flags: uninsdeletekey
Root: HKLM; Subkey: "Software\Classes\CLSID\{{#Terminal}\LocalServer32"; ValueType: string; ValueData: """{app}\{#AppExe}"" --console"
; The dot keeps the \ at the end of a drive away from the quote.
Root: HKLM; Subkey: "Software\Classes\Directory\shell\ConsoleLabs"; ValueType: string; ValueData: "Open in {#AppName}"; Flags: uninsdeletekey; Tasks: folders
Root: HKLM; Subkey: "Software\Classes\Directory\shell\ConsoleLabs"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\{#AppExe}"; Tasks: folders
Root: HKLM; Subkey: "Software\Classes\Directory\shell\ConsoleLabs\command"; ValueType: string; ValueData: """{app}\{#AppExe}"" ""%V\."""; Tasks: folders
Root: HKLM; Subkey: "Software\Classes\Directory\Background\shell\ConsoleLabs"; ValueType: string; ValueData: "Open in {#AppName}"; Flags: uninsdeletekey; Tasks: folders
Root: HKLM; Subkey: "Software\Classes\Directory\Background\shell\ConsoleLabs"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\{#AppExe}"; Tasks: folders
Root: HKLM; Subkey: "Software\Classes\Directory\Background\shell\ConsoleLabs\command"; ValueType: string; ValueData: """{app}\{#AppExe}"" ""%V\."""; Tasks: folders
Root: HKLM; Subkey: "Software\Classes\Drive\shell\ConsoleLabs"; ValueType: string; ValueData: "Open in {#AppName}"; Flags: uninsdeletekey; Tasks: folders
Root: HKLM; Subkey: "Software\Classes\Drive\shell\ConsoleLabs"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\{#AppExe}"; Tasks: folders
Root: HKLM; Subkey: "Software\Classes\Drive\shell\ConsoleLabs\command"; ValueType: string; ValueData: """{app}\{#AppExe}"" ""%V\."""; Tasks: folders
; Written by the program's menu; it only goes when the program does.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Console Labs drop-down"; Flags: uninsdeletevalue dontcreatekey

[Run]
; Through explorer.exe, so that nothing started here has Setup's administrator rights. The drop-down was closed with the
; rest. A silent install is the program updating itself: a window again, too.
Filename: "{win}\explorer.exe"; Parameters: """{app}\Drop-down.lnk"""; Flags: nowait; Check: DropsDown
Filename: "{win}\explorer.exe"; Parameters: """{app}\{#AppExe}"""; Flags: nowait; Check: WizardSilent
Filename: "{win}\explorer.exe"; Parameters: """{app}\{#AppExe}"""; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent

[Code]
function DropsDown(): Boolean;
begin
  Result := RegValueExists(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Console Labs drop-down');
end;

{ what was chosen before the program's menu was used (src\handoff.rs), or Windows' own choice }
procedure PutBack(Name: String);
var
  Before: String;
begin
  if RegQueryStringValue(HKCU, 'Software\ProtagonistLabs\{#AppName}', Name, Before) then
    RegWriteStringValue(HKCU, 'Console\%%Startup', Name, Before)
  else
    RegDeleteValue(HKCU, 'Console\%%Startup', Name);
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Code: Integer;
  Terminal: String;
begin
  if Step <> usUninstall then Exit;
  { the drop-down has no window to close it by }
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM {#AppExe}', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Sleep(500);
  if RegQueryStringValue(HKCU, 'Console\%%Startup', 'DelegationTerminal', Terminal) and (CompareText(Terminal, '{#Terminal}') = 0) then
  begin
    PutBack('DelegationConsole');
    PutBack('DelegationTerminal');
  end;
  RegDeleteKeyIncludingSubkeys(HKCU, 'Software\ProtagonistLabs\{#AppName}');
  RegDeleteKeyIfEmpty(HKCU, 'Software\ProtagonistLabs');
end;

{ A silent Setup (the app's own update) that ends without installing, a file it could not replace say, has already closed
  the app: start the copy that is there again, and it offers the update as before. }
var
  UpdateBegun, UpdateIsIn: Boolean;

<event('InitializeWizard')>
procedure NoteBegun();
begin
  UpdateBegun := WizardSilent;
end;

<event('CurStepChanged')>
procedure NoteInstalled(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then UpdateIsIn := True;
end;

<event('DeinitializeSetup')>
procedure StartAgain();
var
  ResultCode: Integer;
begin
  if UpdateBegun and not UpdateIsIn and FileExists(ExpandConstant('{app}\{#AppExe}')) then
  begin
    ExecAsOriginalUser(ExpandConstant('{win}\explorer.exe'), '"' + ExpandConstant('{app}\{#AppExe}') + '"', '', SW_SHOWNORMAL, ewNoWait, ResultCode);
  end;
end;
