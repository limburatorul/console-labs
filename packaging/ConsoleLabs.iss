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
; rest. A silent install is the program updating itself: a window again too, if there was one.
Filename: "{win}\explorer.exe"; Parameters: """{app}\Drop-down.lnk"""; Flags: nowait; Check: DropsDown
Filename: "{win}\explorer.exe"; Parameters: """{app}\{#AppExe}"""; Flags: nowait; Check: ComesBackOpen
Filename: "{win}\explorer.exe"; Parameters: """{app}\{#AppExe}"""; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent

[Code]
{ How the app was before Setup closed it, so that a silent install (the app's own update, or Launchpad's) leaves it the same
  way: a window comes back as a window, a closed app stays closed. }
function FindWindowExW(Parent, After: HWND; ClassName, Title: Cardinal): HWND; external 'FindWindowExW@user32.dll stdcall';
function IsWindowVisible(Wnd: HWND): BOOL; external 'IsWindowVisible@user32.dll stdcall';
function GetWindowTextLengthW(Wnd: HWND): Integer; external 'GetWindowTextLengthW@user32.dll stdcall';
function GetWindowLongW(Wnd: HWND; Index: Integer): Longint; external 'GetWindowLongW@user32.dll stdcall';
function GetWindowThreadProcessId(Wnd: HWND; var ProcessId: Cardinal): Cardinal; external 'GetWindowThreadProcessId@user32.dll stdcall';
function OpenProcess(Access: Cardinal; Inherit: BOOL; ProcessId: Cardinal): THandle; external 'OpenProcess@kernel32.dll stdcall';
function QueryFullProcessImageNameW(Process: THandle; Flags: Cardinal; Name: String; var Size: Cardinal): BOOL; external 'QueryFullProcessImageNameW@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): BOOL; external 'CloseHandle@kernel32.dll stdcall';

var
  WasOpen: Boolean;

procedure NoteWindows(Exe: String);
var
  Wnd: HWND;
  ProcessId, Size: Cardinal;
  Process: THandle;
  Name: String;
begin
  Wnd := FindWindowExW(0, 0, 0, 0);
  while Wnd <> 0 do
  begin
    ProcessId := 0;
    GetWindowThreadProcessId(Wnd, ProcessId);
    Process := OpenProcess($1000, False, ProcessId);  { PROCESS_QUERY_LIMITED_INFORMATION }
    if Process <> 0 then
    begin
      Size := 1024;
      Name := StringOfChar(' ', Size);
      if QueryFullProcessImageNameW(Process, 0, Name, Size) then if CompareText(ExtractFileName(Copy(Name, 1, Size)), Exe) = 0 then
      begin
        { on the screen or minimized, with a title, and not a tool window (a flyout, a tooltip, a desktop widget) }
        if IsWindowVisible(Wnd) then if (GetWindowTextLengthW(Wnd) > 0) and ((GetWindowLongW(Wnd, -20) and $80) = 0) then WasOpen := True;
      end;
      CloseHandle(Process);
    end;
    Wnd := FindWindowExW(0, Wnd, 0, 0);
  end;
end;

function ComesBackOpen(): Boolean;
begin
  Result := WizardSilent and WasOpen;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  NoteWindows('{#AppExe}');
  Result := '';
end;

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
  if UpdateBegun and WasOpen and not UpdateIsIn and FileExists(ExpandConstant('{app}\{#AppExe}')) then
  begin
    ExecAsOriginalUser(ExpandConstant('{win}\explorer.exe'), '"' + ExpandConstant('{app}\{#AppExe}') + '"', '', SW_SHOWNORMAL, ewNoWait, ResultCode);
  end;
end;
