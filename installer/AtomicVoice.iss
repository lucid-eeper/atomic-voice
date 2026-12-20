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

[Files]
Source: "..\target\release\AtomicVoice.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\ai_voice\rvc_infer.py"; DestDir: "{app}\ai_voice"; Flags: ignoreversion
Source: "..\ai_voice\rvc_worker.py"; DestDir: "{app}\ai_voice"; Flags: ignoreversion
Source: "..\ai_voice\setup_rvc.ps1"; DestDir: "{app}\ai_voice"; Flags: ignoreversion
Source: "..\voices\README.txt"; DestDir: "{app}\voices"; Flags: onlyifdoesntexist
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
