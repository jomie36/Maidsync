#ifndef AppVersion
  #define AppVersion "0.1.1"
#endif

[Setup]
AppId={{8E4C2A7D-9F1B-4D62-A3E5-7C8B9D0E1F2A}
AppName=Maidsync
AppVersion={#AppVersion}
AppPublisher=jomie36
AppPublisherURL=https://github.com/jomie36/Maidsync
DefaultDirName={autopf}\Maidsync
DefaultGroupName=Maidsync
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=Maidsync-Setup-{#AppVersion}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "german"; MessagesFile: "compiler:Languages\German.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "Maidsync beim Windows-Start automatisch im Hintergrund starten"; GroupDescription: "Autostart:"; Flags: unchecked

[Files]
Source: "..\target\release\maidsync.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Maidsync"; Filename: "{app}\maidsync.exe"
Name: "{group}\Maidsync deinstallieren"; Filename: "{uninstallexe}"
Name: "{autodesktop}\Maidsync"; Filename: "{app}\maidsync.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Maidsync"; ValueData: """{app}\maidsync.exe"" --no-browser"; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\maidsync.exe"; Description: "Maidsync jetzt starten"; Flags: nowait postinstall skipifsilent
