#ifndef MyAppVersion
  #define MyAppVersion "0.2.0"
#endif

[Setup]
AppId={{8E9A7A42-6D1C-4B9E-9B0D-3A1C7F5D2E10}
AppName=Atomic Voice
AppVersion={#MyAppVersion}
AppVerName=Atomic Voice v{#MyAppVersion}
AppPublisher=Atomic Voice
AppPublisherURL=https://voice.lucideeper.com
AppSupportURL=https://voice.lucideeper.com
AppUpdatesURL=https://voice.lucideeper.com
DefaultDirName={localappdata}\Atomic Voice
DefaultGroupName=Atomic Voice
AllowNoIcons=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=AtomicVoiceSetup
SetupIconFile=..\assets\atomic_voice.ico
LicenseFile=..\LICENSE
UninstallDisplayIcon={app}\AtomicVoice.exe
Compression=lzma2
SolidCompression=no
VersionInfoVersion={#MyAppVersion}.0
VersionInfoCompany=Atomic Voice
VersionInfoDescription=Atomic Voice Setup
VersionInfoProductName=Atomic Voice
VersionInfoProductVersion={#MyAppVersion}
VersionInfoCopyright=Copyright (C) 2026 Lucid
WizardStyle=modern
CloseApplications=force
CloseApplicationsFilter=AtomicVoice.exe,voice.exe
RestartApplications=no
DisableProgramGroupPage=yes
; Writes "Setup Log <date> #NNN.txt" to %TEMP%; the app reads it if an update did not finish.
SetupLogging=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[InstallDelete]
Type: files; Name: "{app}\voice.exe"
; Inside mic-setup.exe since v0.4.0.
Type: files; Name: "{app}\atomic_voice_apo.dll"

[Files]
Source: "..\target\release\AtomicVoice.exe"; DestDir: "{app}"; Flags: ignoreversion
; AI Voice (ai_voice, voices) is not in public builds. An existing ai_voice or voices folder
; from an older version is left alone: no [InstallDelete] entry touches it.
; Cable-free mode and headphone effects: the program that puts the plugin on or takes it off when
; asked. The plugin is inside it. Build with build-plugin.ps1: the app starts only this very file.
Source: "..\mic-setup\target\release\mic-setup.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\THIRD_PARTY_LICENSES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\THIRD_PARTY_CRATES.html"; DestDir: "{app}"; Flags: ignoreversion
Source: "ONNXRUNTIME_THIRD_PARTY_NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Registry]
; Removes the "Start with Windows" entry (startup.rs) on uninstall. Creates nothing.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Voice"; Flags: uninsdeletevalue dontcreatekey

[Icons]
Name: "{group}\Atomic Voice"; Filename: "{app}\AtomicVoice.exe"
Name: "{group}\Uninstall Atomic Voice"; Filename: "{app}\AtomicVoice.exe"; Parameters: "--uninstall"
Name: "{autodesktop}\Atomic Voice"; Filename: "{app}\AtomicVoice.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\AtomicVoice.exe"; Description: "Launch Atomic Voice"; Flags: nowait postinstall skipifsilent
Filename: "{app}\AtomicVoice.exe"; Flags: nowait postinstall skipifnotsilent

[UninstallRun]
; Removes the app's NVIDIA power profile (set while an RTX noise mode is chosen).
Filename: "{app}\AtomicVoice.exe"; Parameters: "--remove-nv-profile"; Flags: runhidden waituntilterminated; RunOnceId: "RemoveNvProfile"

[Code]
const
  Entry = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#SetupSetting("AppId")}_is1';

function Installed(const Name: String): String;
var
  Key: String;
begin
  Key := Entry;
  StringChangeEx(Key, '{{', '{', True);
  if not RegQueryStringValue(HKCU, Key, Name, Result) then
    Result := '';
end;

function HasParam(const Name: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), Name) = 0 then
      Result := True;
end;

{ The uninstaller window, from the copies inside this setup: nothing from the installed folder is
  started, so it works when files there are missing or were changed. }
procedure OpenUninstaller(const Dir: String);
var
  Code: Integer;
begin
  ExtractTemporaryFile('mic-setup.exe');
  ExtractTemporaryFile('AtomicVoice.exe');
  Exec(ExpandConstant('{tmp}\AtomicVoice.exe'), '--uninstall-from "' + RemoveBackslash(Dir) + '" fresh', '', SW_SHOWNORMAL, ewWaitUntilTerminated, Code);
end;

{ Started by hand while Atomic Voice is installed: repair, update or uninstall? The app's updater,
  winget and the web installer start this silently and never see the question.
  The web installer opens the uninstaller with /OPENUNINSTALLER /DIR="folder". }
function InitializeSetup(): Boolean;
var
  Dir, Version, What: String;
  Old, New: Int64;
  Labels: TArrayOfString;
begin
  Result := True;
  Dir := Installed('InstallLocation');
  if HasParam('/OPENUNINSTALLER') then begin
    Dir := ExpandConstant('{param:DIR|' + Dir + '}');
    if Dir <> '' then
      OpenUninstaller(Dir);
    Result := False;
    Exit;
  end;
  if WizardSilent or (Dir = '') then
    Exit;
  { The registry can be behind, so the program itself comes first. }
  if not GetVersionNumbersString(AddBackslash(Dir) + 'AtomicVoice.exe', Version) then
    Version := Installed('DisplayVersion');
  What := 'Repair' + #13#10 + 'Puts all files of the app back.';
  if StrToVersion(Version, Old) and StrToVersion('{#MyAppVersion}', New) then begin
    if ComparePackedVersion(New, Old) > 0 then
      What := 'Update to v{#MyAppVersion}' + #13#10 + 'Also puts all files of the app back.'
    else if ComparePackedVersion(New, Old) < 0 then
      What := 'Go back to v{#MyAppVersion}' + #13#10 + 'Your version is newer than this installer.';
  end;
  SetArrayLength(Labels, 2);
  Labels[0] := What;
  Labels[1] := 'Uninstall' + #13#10 + 'Also works when files are missing or were changed.';
  case TaskDialogMsgBox('Atomic Voice is installed', 'Your settings, presets, downloads and recordings stay, unless you choose otherwise while uninstalling.', mbInformation, MB_YESNOCANCEL, Labels, 0) of
    IDNO: begin
      OpenUninstaller(Dir);
      Result := False;
    end;
    IDCANCEL: Result := False;
  end;
end;

{ Installed apps and the Start menu open the app's own uninstaller window (src/uninstall). It runs
  the uninstaller made here without a window. QuietUninstallString stays as it is, for winget. }
procedure CurStepChanged(Step: TSetupStep);
var
  Key: String;
begin
  if Step = ssPostInstall then begin
    Key := Entry;
    StringChangeEx(Key, '{{', '{', True);
    if RegKeyExists(HKCU, Key) then
      RegWriteStringValue(HKCU, Key, 'UninstallString', ExpandConstant('"{app}\AtomicVoice.exe" --uninstall'));
  end;
end;

{ Started by hand: show that window instead. If it can't open, go on here. }
function InitializeUninstall(): Boolean;
var
  Code: Integer;
begin
  Result := UninstallSilent or
    not (Exec(ExpandConstant('{app}\AtomicVoice.exe'), '--uninstall', '', SW_SHOWNORMAL, ewWaitUntilTerminated, Code) and (Code = 0));
end;

function PartsAreOn(): Boolean;
begin
  Result := RegKeyExists(HKLM64, 'SOFTWARE\Atomic Voice\Mic') or RegKeyExists(HKLM64, 'SOFTWARE\Atomic Voice\Headphones');
end;

{ The plugins for the mic and the headphones lie outside this folder, so taking them off needs one
  Windows prompt. The app does it: it never starts a changed mic-setup.exe as administrator.
  Without it the sound keeps working, so a "No" does not stop the uninstall. }
procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Code: Integer;
begin
  { /LEAVEPARTS: the window has taken them off already, or was told to leave them. }
  if (Step = usUninstall) and PartsAreOn() and not HasParam('/LEAVEPARTS') then begin
    Exec(ExpandConstant('{app}\AtomicVoice.exe'), '--take-off all', '', SW_HIDE, ewWaitUntilTerminated, Code);
    if PartsAreOn() then
      SuppressibleMsgBox('A part of Atomic Voice is still on your mic or headphones. Your mic sounds plain, and headphones keep the effects as you last set them.' + #13#10#13#10 +
        'To take it off, install Atomic Voice again and uninstall it once more.', mbInformation, MB_OK, IDOK);
  end;
end;
