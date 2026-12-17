#ifndef MyAppVersion
  #define MyAppVersion "0.2.0"
#endif

[Setup]
AppId={{8E9A7A42-6D1C-4B9E-9B0D-3A1C7F5D2E10}
AppName=Atomic Voice
AppVersion={#MyAppVersion}
AppVerName=Atomic Voice v{#MyAppVersion}
AppPublisher=Atomic Voice
AppPublisherURL=https://atomic-voice.quietpost-7k2.workers.dev
AppSupportURL=https://atomic-voice.quietpost-7k2.workers.dev
AppUpdatesURL=https://atomic-voice.quietpost-7k2.workers.dev
DefaultDirName={localappdata}\Atomic Voice
DefaultGroupName=Atomic Voice
AllowNoIcons=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=AtomicVoiceSetup
SetupIconFile=..\assets\atomic_voice.ico
UninstallDisplayIcon={app}\voice.exe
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
CloseApplicationsFilter=voice.exe
RestartApplications=no
DisableProgramGroupPage=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "..\target\release\voice.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\ai_voice\rvc_infer.py"; DestDir: "{app}\ai_voice"; Flags: ignoreversion
Source: "..\ai_voice\rvc_worker.py"; DestDir: "{app}\ai_voice"; Flags: ignoreversion
Source: "..\ai_voice\setup_rvc.ps1"; DestDir: "{app}\ai_voice"; Flags: ignoreversion
Source: "..\voices\README.txt"; DestDir: "{app}\voices"; Flags: onlyifdoesntexist

[Icons]
Name: "{group}\Atomic Voice"; Filename: "{app}\voice.exe"
Name: "{group}\Uninstall Atomic Voice"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Atomic Voice"; Filename: "{app}\voice.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\voice.exe"; Description: "Launch Atomic Voice"; Flags: nowait postinstall skipifsilent
Filename: "{app}\voice.exe"; Flags: nowait postinstall skipifnotsilent
