; Windows installer for batrix-ai (Inno Setup 6). Per-user: no admin rights,
; installs into %LOCALAPPDATA%\Programs\batrix-ai, so the in-app updater can
; replace the exe there. Built by the Release workflow:
;   ISCC /DAppVersion=<version> /DSourceExe=<path to batrix-ai.exe>
;        /DServerExe=<path to batrix-ai-server.exe>
;        /DOutputDir=<dir> /DIconFile=<path to icon.ico> installer.iss
; Output: batrix-ai-<version>-windows-x86_64-setup.exe

#ifndef AppVersion
  #error AppVersion is required (/DAppVersion=...)
#endif

[Setup]
; Never change: Windows matches upgrades and the uninstaller by this id.
; It is batrix-ai's own id, distinct from upstream Gentle Shell's, so both
; apps install side by side.
AppId={{F9694CD2-D34D-4406-B48A-173382F5D437}
AppName=batrix-ai
AppVersion={#AppVersion}
AppVerName=batrix-ai {#AppVersion}
AppPublisher=FloatBatti
AppPublisherURL=https://github.com/FloatBatti/batrix-ai
AppSupportURL=https://github.com/FloatBatti/batrix-ai/issues
AppUpdatesURL=https://github.com/FloatBatti/batrix-ai/releases
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\batrix-ai
DisableProgramGroupPage=yes
DisableDirPage=auto
OutputDir={#OutputDir}
OutputBaseFilename=batrix-ai-{#AppVersion}-windows-x86_64-setup
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\batrix-ai.exe
UninstallDisplayName=batrix-ai
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Close a running batrix-ai before replacing it, and start it again after.
CloseApplications=yes
RestartApplications=yes
; `gsd` goes on the user PATH: tell running programs the environment changed.
ChangesEnvironment=yes

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; Flags: ignoreversion
; The server this machine's agents run in, so they outlive the app. One
; still running is stopped first (a running exe can't be overwritten); its
; sessions come back when the app starts it again.
Source: "{#ServerExe}"; DestDir: "{app}"; Flags: ignoreversion; BeforeInstall: StopServer
; `gsd`: open batrix-ai from any terminal folder (see crates/app/src/platform/gsd.rs).
Source: "gsd.cmd"; DestDir: "{app}\bin"; Flags: ignoreversion
; The batrix kit, found next to the app (crates/app/src/features/kit/mod.rs, `bundled`).
Source: "..\..\kit\*"; DestDir: "{app}\kit"; Excludes: "tests\*,.github\*,.gitignore"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\batrix-ai"; Filename: "{app}\batrix-ai.exe"
Name: "{autodesktop}\batrix-ai"; Filename: "{app}\batrix-ai.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\batrix-ai.exe"; Description: "{cm:LaunchProgram,batrix-ai}"; Flags: nowait postinstall skipifsilent

[InstallDelete]
; An upgrade over float-ai-ui (same AppId, so its folder is kept): drop its
; exe, the copy an in-app update left, and its shortcuts.
Type: files; Name: "{app}\float-ai-ui.exe"
Type: files; Name: "{app}\float-ai-ui.exe.old"
Type: files; Name: "{autoprograms}\float-ai-ui.lnk"
Type: files; Name: "{autodesktop}\float-ai-ui.lnk"

[UninstallDelete]
; The previous exe an in-app update leaves until the next start.
Type: files; Name: "{app}\batrix-ai.exe.old"
Type: files; Name: "{app}\batrix-ai-server.exe.old"

[UninstallRun]
Filename: "{app}\batrix-ai-server.exe"; Parameters: "stop"; Flags: runhidden; RunOnceId: "StopServer"

[Registry]
; Append {app}\bin to the user PATH once; the uninstaller takes it out again.
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}\bin"; Check: NeedsAddPath(ExpandConstant('{app}\bin'))

[Code]
// CloseApplications only checks the files [Files] replaces: also close a
// running float-ai-ui.exe, which [InstallDelete] removes.
procedure RegisterExtraCloseApplicationsResources;
begin
  RegisterExtraCloseApplicationsResource(False, ExpandConstant('{app}\float-ai-ui.exe'));
end;

procedure StopServer;
var
  Server: string;
  Code: Integer;
begin
  Server := ExpandConstant('{app}\batrix-ai-server.exe');
  if FileExists(Server) then
    Exec(Server, 'stop', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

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
