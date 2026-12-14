; Per-user Windows installer: no administrator rights, so the self-updater
; can replace the installed folder in place. Built by the release workflow:
;   ISCC.exe /DAppVersion=1.2.3 /DSource=<unpacked Torflix folder> /O<out> torflix.iss

#ifndef AppVersion
  #error Pass /DAppVersion=<version>
#endif
#ifndef Source
  #error Pass /DSource=<folder holding torflix-desktop.exe>
#endif

[Setup]
AppId={{6F1C8B52-3E1A-4D0B-9C47-2B5E8A7D4F10}
AppName=Torflix
AppVersion={#AppVersion}
AppVerName=Torflix {#AppVersion}
AppPublisher=Torflix
AppPublisherURL=https://github.com/BugraEryilmaz/torflix
; Per user: %LOCALAPPDATA%\Programs\Torflix. Torflix keeps its data, cache
; and logs elsewhere, and updates itself by swapping this folder.
PrivilegesRequired=lowest
DefaultDirName={autopf}\Torflix
DisableDirPage=yes
DisableProgramGroupPage=yes
UsePreviousAppDir=no
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
WizardStyle=modern
SetupIconFile=..\..\assets\torflix.ico
UninstallDisplayIcon={app}\torflix-desktop.exe
UninstallDisplayName=Torflix
Compression=lzma2/max
SolidCompression=yes
CloseApplications=yes
OutputBaseFilename=torflix-{#AppVersion}-windows-x86_64-setup

[Tasks]
Name: desktopicon; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "{#Source}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Torflix"; Filename: "{app}\torflix-desktop.exe"
Name: "{autodesktop}\Torflix"; Filename: "{app}\torflix-desktop.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\torflix-desktop.exe"; Description: "Start Torflix"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Updates replace the folder's files and may leave its siblings behind.
Type: filesandordirs; Name: "{app}"
Type: filesandordirs; Name: "{app}.new"
Type: filesandordirs; Name: "{app}.previous"
Type: filesandordirs; Name: "{app}.failed"
