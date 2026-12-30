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
Name: "{group}\Uninstall Atomic Voice"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Atomic Voice"; Filename: "{app}\AtomicVoice.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\AtomicVoice.exe"; Description: "Launch Atomic Voice"; Flags: nowait postinstall skipifsilent
Filename: "{app}\AtomicVoice.exe"; Flags: nowait postinstall skipifnotsilent

[UninstallRun]
; Removes the app's NVIDIA power profile (set while an RTX noise mode is chosen).
Filename: "{app}\AtomicVoice.exe"; Parameters: "--remove-nv-profile"; Flags: runhidden waituntilterminated; RunOnceId: "RemoveNvProfile"

[Code]
{ The mic plugin lies outside this folder, so taking it off needs one Windows prompt.
  The app does it: it never starts a changed mic-setup.exe as administrator.
  Without it the mic keeps working as a plain mic, so a "No" does not stop the uninstall. }
procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Code: Integer;
begin
  if (Step = usUninstall) and RegKeyExists(HKLM64, 'SOFTWARE\Atomic Voice\Mic') then
    if not Exec(ExpandConstant('{app}\AtomicVoice.exe'), '--take-off mic', '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
      SuppressibleMsgBox('The Atomic Voice plugin is still on your microphone. It does no harm: apps hear your plain mic.' + #13#10#13#10 +
        'To take it off, install Atomic Voice again and choose "Remove the plugin" where you pick what your apps hear.', mbInformation, MB_OK, IDOK);
  if (Step = usUninstall) and RegKeyExists(HKLM64, 'SOFTWARE\Atomic Voice\Headphones') then
    if not Exec(ExpandConstant('{app}\AtomicVoice.exe'), '--take-off headphones', '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
      SuppressibleMsgBox('The Atomic Voice headphone effects are still on your headphones, with your last settings.' + #13#10#13#10 +
        'To take them off, install Atomic Voice again and choose "Remove the effects" on the Headphones page.', mbInformation, MB_OK, IDOK);
end;
