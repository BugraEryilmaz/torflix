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
; Outside {app}: an update swaps that folder and would take the uninstaller.
UninstallFilesDir={autopf}\Torflix Uninstall
UninstallDisplayName=Torflix
Compression=lzma2/max
SolidCompression=yes
CloseApplications=yes
OutputBaseFilename=torflix-{#AppVersion}-windows-x86_64-setup

[Tasks]
Name: desktopicon; Description: "Create a desktop shortcut"; Flags: unchecked

[InstallDelete]
; Files of an older yt-dlp must not mix with the new one's.
Type: filesandordirs; Name: "{app}\yt-dlp"

[Files]
Source: "{#Source}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Torflix"; Filename: "{app}\torflix-desktop.exe"
Name: "{autodesktop}\Torflix"; Filename: "{app}\torflix-desktop.exe"; Tasks: desktopicon

[Registry]
; Torflix registers its own start at sign-in, when the viewer asks for it in
; Settings. Uninstalling removes that.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Torflix"; Flags: dontcreatekey uninsdeletevalue
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run"; ValueType: none; ValueName: "Torflix"; Flags: dontcreatekey uninsdeletevalue

[Run]
Filename: "{app}\torflix-desktop.exe"; Description: "Start Torflix"; Flags: nowait postinstall skipifsilent

[Code]
// Torflix updates itself, so an older installer run later would replace a
// newer version, whose database the older one may not open.
function InstalledVersion(): String;
var
  Json: AnsiString;
  Start, Stop: Integer;
begin
  Result := '';
  if not LoadStringFromFile(ExpandConstant('{autopf}\Torflix\torflix-package.json'), Json) then
    Exit;
  Start := Pos('"version"', Json);
  if Start = 0 then
    Exit;
  Delete(Json, 1, Start + Length('"version"') - 1);
  Start := Pos('"', Json);
  if Start = 0 then
    Exit;
  Delete(Json, 1, Start);
  Stop := Pos('"', Json);
  if Stop > 1 then
    Result := Copy(Json, 1, Stop - 1);
end;

// Compares dotted versions part by part: -1, 0 or 1.
function CompareVersions(A, B: String): Integer;
var
  PartA, PartB, Dot: Integer;
begin
  Result := 0;
  while (Result = 0) and ((A <> '') or (B <> '')) do
  begin
    Dot := Pos('.', A);
    if Dot = 0 then Dot := Length(A) + 1;
    PartA := StrToIntDef(Copy(A, 1, Dot - 1), 0);
    Delete(A, 1, Dot);
    Dot := Pos('.', B);
    if Dot = 0 then Dot := Length(B) + 1;
    PartB := StrToIntDef(Copy(B, 1, Dot - 1), 0);
    Delete(B, 1, Dot);
    if PartA < PartB then Result := -1
    else if PartA > PartB then Result := 1;
  end;
end;

// Uninstalling deletes the whole folder, so install only into Torflix's own.
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if CompareText(ExpandConstant('{app}'), ExpandConstant('{autopf}\Torflix')) <> 0 then
    Result := 'Torflix installs only into ' + ExpandConstant('{autopf}\Torflix') + '.';
end;

// Checked after Setup has closed Torflix and before it writes any file, so an
// update that finished meanwhile still counts.
procedure CurStepChanged(CurStep: TSetupStep);
var
  Installed: String;
begin
  if CurStep <> ssInstall then
    Exit;
  Installed := InstalledVersion();
  if (Installed <> '') and (CompareVersions(Installed, '{#AppVersion}') > 0) then
  begin
    SuppressibleMsgBox('Torflix ' + Installed + ' is already installed, which is newer than this installer ({#AppVersion}). Start Torflix from the Start menu instead.', mbInformation, MB_OK, IDOK);
    Abort;
  end;
end;

[UninstallDelete]
; Updates replace the folder's files and may leave its siblings behind.
Type: filesandordirs; Name: "{app}"
Type: filesandordirs; Name: "{app}.new"
Type: filesandordirs; Name: "{app}.previous"
Type: filesandordirs; Name: "{app}.failed"
