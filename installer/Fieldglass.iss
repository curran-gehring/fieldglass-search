#ifndef Stage
#error Stage must point to the verified payload
#endif
[Setup]
AppId={{3E788964-0A73-41B8-8C7C-7FF089C66652}
AppName=Fieldglass Beta
AppVersion=0.3.0-beta.1
VersionInfoVersion=0.3.0.1
AppVerName=Fieldglass 0.3.0 Beta 1
DefaultDirName={localappdata}\FieldglassBeta
UsePreviousAppDir=no
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0.19041
WizardStyle=modern
OutputBaseFilename=Fieldglass-0.3.0-beta.1-windows-x64-setup
Compression=lzma2/fast
SolidCompression=no
UninstallDisplayIcon={app}\bin\rustyfiles.exe
UninstallFilesDir={app}\uninstall
CloseApplications=no
RestartApplications=no
AllowCancelDuringInstall=yes
SetupMutex=FieldglassBetaSetup
InfoBeforeFile=NOTICE.txt
[Files]
Source: "{#Stage}\bin\*"; DestDir: "{app}\bin"; Flags: ignoreversion recursesubdirs
Source: "{#Stage}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs
Source: "{#Stage}\gemma2\*.gguf"; DestDir: "{app}\gemma2"; Flags: ignoreversion nocompression
Source: "{#Stage}\gemma2\runtime\*"; DestDir: "{app}\gemma2\runtime"; Flags: ignoreversion recursesubdirs
[Icons]
Name: "{userprograms}\RustyFiles with Fieldglass Beta"; Filename: "{app}\bin\fieldglass.exe"; Parameters: "--launch ""{app}\bin\rustyfiles.exe"""; WorkingDir: "{app}\bin"; IconFilename: "{app}\bin\rustyfiles.exe"
[Run]
Filename: "{app}\bin\fieldglass.exe"; Parameters: "--launch ""{app}\bin\rustyfiles.exe"""; Description: "Open RustyFiles with Fieldglass Beta"; Flags: nowait postinstall skipifsilent
[Code]
function GetFileAttributes(Name: String): Cardinal;
  external 'GetFileAttributesW@kernel32.dll stdcall';

function UnsafePath(Path: String): Boolean;
var Attr: Cardinal;
begin
  Attr := GetFileAttributes(Path);
  Result := (Attr <> $FFFFFFFF) and ((Attr and $400) <> 0);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var Root: String;
begin
  Root := ExpandConstant('{app}');
  Result := '';
  if UnsafePath(Root) or UnsafePath(Root+'\bin') or UnsafePath(Root+'\gemma2') or
     UnsafePath(Root+'\gemma2\runtime') or UnsafePath(Root+'\licenses') or UnsafePath(Root+'\uninstall') then
    Result := 'Cannot install into a linked folder.'
  else if FileExists(Root+'\fieldglass-beta-install.txt') then
    Result := 'Remove the source beta with its uninstall script first.'
  else if DirExists(Root+'\bin') or FileExists(Root+'\stop-workers') or
    FileExists(ExpandConstant('{userprograms}\RustyFiles with Fieldglass Beta.lnk')) then
    Result := 'Remove the previous Fieldglass Beta installation and its shortcut before installing.'
  else if (GetEnv('FIELDGLASS_BETA_PROFILE') <> '') then
    Result := 'Clear the FIELDGLASS_BETA_PROFILE override before installing.';
end;

function BetaInUse(Relative: String): Boolean;
var Path: String; Stream: TFileStream;
begin
  Path := ExpandConstant('{app}\') + Relative;
  Result := False;
  if not FileExists(Path) then exit;
  // Open existing files only. A mapped executable denies write access.
  try
    Stream := TFileStream.Create(Path, fmOpenWrite or fmShareDenyNone);
    Stream.Free;
  except
    Result := True;
  end;
end;

function BetaRunning(): Boolean;
begin
  Result := BetaInUse('bin\fieldglass.exe') or BetaInUse('bin\rustyfiles.exe') or
    BetaInUse('bin\directlook.exe') or BetaInUse('bin\rustyfiles-shellguard.exe') or
    BetaInUse('gemma2\runtime\llama-server.exe');
end;

function InitializeUninstall(): Boolean;
var I: Integer; Stop: String;
begin
  Stop := ExpandConstant('{app}\stop-workers');
  Result := False;
  if FileExists(Stop) or UnsafePath(Stop) then exit;
  if not SaveStringToFile(Stop, 'pause', False) then exit;
  try
    for I := 1 to 20 do begin
      if not BetaRunning() then begin
        Result := True;
        exit;
      end;
      Sleep(500);
    end;
    SuppressibleMsgBox('Choose Quit from the RustyFiles Beta tray icon. Close DirectLook and retry after indexing stops.', mbError, MB_OK, IDOK);
  finally
    DeleteFile(Stop);
  end;
end;
