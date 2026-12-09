; Windows installer for polymate (Inno Setup 6). Per-user: no admin rights,
; installs into %LOCALAPPDATA%\Programs\polymate, so the in-app updater can
; replace the exe there. Built by the Release workflow:
;   ISCC /DAppVersion=<version> /DSourceExe=<path to polymate.exe>
;        /DServerExe=<path to polymate-server.exe>
;        /DOutputDir=<dir> /DIconFile=<path to icon.ico> installer.iss
; Output: polymate-<version>-windows-x86_64-setup.exe

#ifndef AppVersion
  #error AppVersion is required (/DAppVersion=...)
#endif

[Setup]
; Never change: Windows matches upgrades and the uninstaller by this id.
; It is polymate's own id, distinct from upstream Gentle Shell's, so both
; apps install side by side.
AppId={{F9694CD2-D34D-4406-B48A-173382F5D437}
AppName=Polymate
AppVersion={#AppVersion}
AppVerName=Polymate {#AppVersion}
AppPublisher=FloatBatti
AppPublisherURL=https://github.com/FloatBatti/polymate
AppSupportURL=https://github.com/FloatBatti/polymate/issues
AppUpdatesURL=https://github.com/FloatBatti/polymate/releases
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\polymate
DisableProgramGroupPage=yes
DisableDirPage=auto
OutputDir={#OutputDir}
OutputBaseFilename=polymate-{#AppVersion}-windows-x86_64-setup
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\polymate.exe
UninstallDisplayName=Polymate
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Close a running polymate before replacing it, and start it again after.
CloseApplications=yes
RestartApplications=yes
; Not the server: it has no window, so the Restart Manager can't close it
; and setup would stop on it. StopServer does, once the app is closed and
; can no longer start it again.
CloseApplicationsFilter=polymate.exe,float-ai-ui.exe,batrix-ai.exe,*.dll,*.chm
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
; `gsd`: open polymate from any terminal folder (see crates/app/src/platform/gsd.rs).
Source: "gsd.cmd"; DestDir: "{app}\bin"; Flags: ignoreversion
; The poly kit, found next to the app (crates/app/src/features/kit/mod.rs, `bundled`).
Source: "..\..\kit\*"; DestDir: "{app}\kit"; Excludes: "tests\*,.github\*,.gitignore"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Polymate"; Filename: "{app}\polymate.exe"
Name: "{autodesktop}\Polymate"; Filename: "{app}\polymate.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\polymate.exe"; Description: "{cm:LaunchProgram,Polymate}"; Flags: nowait postinstall skipifsilent

[InstallDelete]
; An upgrade over float-ai-ui (same AppId, so its folder is kept): drop its
; exe, the copy an in-app update left, and its shortcuts.
Type: files; Name: "{app}\float-ai-ui.exe"
Type: files; Name: "{app}\float-ai-ui.exe.old"
Type: files; Name: "{autoprograms}\float-ai-ui.lnk"
Type: files; Name: "{autodesktop}\float-ai-ui.lnk"
; The same over batrix-ai, the name before polymate, and its server.
Type: files; Name: "{app}\batrix-ai.exe"
Type: files; Name: "{app}\batrix-ai.exe.old"
Type: files; Name: "{app}\batrix-ai-server.exe"
Type: files; Name: "{app}\batrix-ai-server.exe.old"
Type: files; Name: "{autoprograms}\batrix-ai.lnk"
Type: files; Name: "{autodesktop}\batrix-ai.lnk"

[UninstallDelete]
; The previous exe an in-app update leaves until the next start.
Type: files; Name: "{app}\polymate.exe.old"
Type: files; Name: "{app}\polymate-server.exe.old"

[Registry]
; Append {app}\bin to the user PATH once; the uninstaller takes it out again.
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}\bin"; Check: NeedsAddPath(ExpandConstant('{app}\bin'))

[Code]
// CloseApplications only checks the files [Files] replaces: also close a
// running float-ai-ui.exe or batrix-ai.exe, which [InstallDelete] removes.
procedure RegisterExtraCloseApplicationsResources;
begin
  RegisterExtraCloseApplicationsResource(False, ExpandConstant('{app}\float-ai-ui.exe'));
  RegisterExtraCloseApplicationsResource(False, ExpandConstant('{app}\batrix-ai.exe'));
end;

// Run a PowerShell `Script`, hidden, and wait for it.
procedure RunPowerShell(Script: string);
var
  Code: Integer;
begin
  Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "' + Script + '"',
    '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

// `Path` as a PowerShell single-quoted string.
function Quoted(Path: string): string;
begin
  Result := Path;
  StringChangeEx(Result, '''', '''''', True);
  Result := '''' + Result + '''';
end;

// End every process running the exe at `Path`, at once.
procedure KillExe(Path: string);
begin
  RunPowerShell('Get-Process | Where-Object { $_.Path -eq ' + Quoted(Path) +
    ' } | Stop-Process -Force');
end;

// Ask the server at `Server` to stop; one that is still running after it
// answered (or never did) is ended.
procedure StopServerAt(Server: string);
var
  Code: Integer;
begin
  if not FileExists(Server) then
    exit;
  Exec(Server, 'stop', '', SW_HIDE, ewWaitUntilTerminated, Code);
  KillExe(Server);
end;

// Stop the server before its exe is replaced.
procedure StopServer;
begin
  StopServerAt(ExpandConstant('{app}\polymate-server.exe'));
end;

// Close the app at `App` (its window is asked first, for 10 seconds), so it
// can't start its server again; then stop the server.
procedure StopPolymate(App: string);
begin
  RunPowerShell('Get-Process | Where-Object { $_.Path -eq ' + Quoted(App) +
    ' } | ForEach-Object { [void]$_.CloseMainWindow(); ' +
    'if (-not $_.WaitForExit(10000)) { $_.Kill() } }');
  StopServer;
end;

// One under the former name stops before [InstallDelete] removes its exe.
procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssInstall then
    StopServerAt(ExpandConstant('{app}\batrix-ai-server.exe'));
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
  // A running app would start the server again and keep its exe in use.
  StopPolymate(ExpandConstant('{app}\polymate.exe'));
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
