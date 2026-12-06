; Windows installer for float-ai-ui (Inno Setup 6). Per-user: no admin rights,
; installs into %LOCALAPPDATA%\Programs\float-ai-ui, so the in-app updater can
; replace the exe there. Built by the Release workflow:
;   ISCC /DAppVersion=<version> /DSourceExe=<path to float-ai-ui.exe>
;        /DOutputDir=<dir> /DIconFile=<path to icon.ico> installer.iss
; Output: float-ai-ui-<version>-windows-x86_64-setup.exe

#ifndef AppVersion
  #error AppVersion is required (/DAppVersion=...)
#endif

[Setup]
; Never change: Windows matches upgrades and the uninstaller by this id.
; It is float-ai-ui's own id, distinct from upstream Gentle Shell's, so both
; apps install side by side.
AppId={{F9694CD2-D34D-4406-B48A-173382F5D437}
AppName=float-ai-ui
AppVersion={#AppVersion}
AppVerName=float-ai-ui {#AppVersion}
AppPublisher=FloatBatti
AppPublisherURL=https://github.com/FloatBatti/float-ai-ui
AppSupportURL=https://github.com/FloatBatti/float-ai-ui/issues
AppUpdatesURL=https://github.com/FloatBatti/float-ai-ui/releases
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\float-ai-ui
DisableProgramGroupPage=yes
DisableDirPage=auto
OutputDir={#OutputDir}
OutputBaseFilename=float-ai-ui-{#AppVersion}-windows-x86_64-setup
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\float-ai-ui.exe
UninstallDisplayName=float-ai-ui
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Close a running float-ai-ui before replacing it, and start it again after.
CloseApplications=yes
RestartApplications=yes
; `gsd` goes on the user PATH: tell running programs the environment changed.
ChangesEnvironment=yes

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; Flags: ignoreversion
; `gsd`: open float-ai-ui from any terminal folder (see crates/app/src/platform/gsd.rs).
Source: "gsd.cmd"; DestDir: "{app}\bin"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\float-ai-ui"; Filename: "{app}\float-ai-ui.exe"
Name: "{autodesktop}\float-ai-ui"; Filename: "{app}\float-ai-ui.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\float-ai-ui.exe"; Description: "{cm:LaunchProgram,float-ai-ui}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; The previous exe an in-app update leaves until the next start.
Type: files; Name: "{app}\float-ai-ui.exe.old"

[Registry]
; Append {app}\bin to the user PATH once; the uninstaller takes it out again.
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}\bin"; Check: NeedsAddPath(ExpandConstant('{app}\bin'))

[Code]
function PathHasEntry(Path, Entry: string): Boolean;
begin
  Result := Pos(';' + Uppercase(Entry) + ';', ';' + Uppercase(Path) + ';') > 0;
end;

function NeedsAddPath(Entry: string): Boolean;
var
  Path: string;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Path) then
    Path := '';
  Result := not PathHasEntry(Path, Entry);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Path, Entry: string;
  P: Integer;
begin
  if CurUninstallStep <> usUninstall then
    exit;
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Path) then
    exit;
  Entry := ExpandConstant('{app}\bin');
  Path := ';' + Path + ';';
  P := Pos(';' + Uppercase(Entry) + ';', Uppercase(Path));
  if P = 0 then
    exit;
  Delete(Path, P, Length(Entry) + 1);
  Path := Copy(Path, 2, Length(Path) - 2);
  RegWriteExpandStringValue(HKCU, 'Environment', 'Path', Path);
end;
