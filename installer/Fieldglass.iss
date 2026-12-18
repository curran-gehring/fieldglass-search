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
Source: "https://github.com/ip7z/7zip/releases/download/26.06/7zr.exe"; DestDir: "{tmp}"; DestName: "7zr.exe"; ExternalSize: 600064; Hash: "e80db2dad715a6c5adabe292d31ed54e11f4e9b99ca349827b50573b175891bc"; Flags: external download ignoreversion deleteafterinstall
Source: "https://github.com/ip7z/7zip/releases/download/26.06/7z2606-x64.exe"; DestDir: "{tmp}"; DestName: "archive.exe"; ExternalSize: 1659704; Hash: "9b697f65ecc2d9b0152f5ee96d72dde522a7827690349d9307935dacf40f42ec"; Flags: external download ignoreversion deleteafterinstall; AfterInstall: Unpack('7zr.exe', 'x -y archive.exe 7z.exe 7z.dll')
Source: "https://github.com/GyanD/codexffmpeg/releases/download/8.1/ffmpeg-8.1-full_build.zip"; DestDir: "{tmp}"; DestName: "ffmpeg.zip"; ExternalSize: 247913948; Hash: "587b1c37de29c5003d01cf65da10001bac43a58b88e61af0fc77c61daff04761"; Flags: external download ignoreversion deleteafterinstall; AfterInstall: Unpack('7z.exe', 'e -y -r -offmpeg ffmpeg.zip ffmpeg.exe ffprobe.exe LICENSE')
Source: "https://github.com/oschwartz10612/poppler-windows/releases/download/v25.07.0-0/Release-25.07.0-0.zip"; DestDir: "{tmp}"; DestName: "poppler.zip"; ExternalSize: 16037650; Hash: "435e6265738470b7ae6498b8a298a4025bacb9349656207ef54d0f069687ce57"; Flags: external download ignoreversion deleteafterinstall; AfterInstall: Unpack('7z.exe', 'x -y poppler.zip')
Source: "https://github.com/tesseract-ocr/tesseract/releases/download/5.5.0/tesseract-ocr-w64-setup-5.5.0.20241111.exe"; DestDir: "{tmp}"; DestName: "tesseract-package.exe"; ExternalSize: 21381872; Hash: "f3fc4236425b690c8be756f35793f77394ee004be0a6460a440c754d892f68bc"; Flags: external download ignoreversion deleteafterinstall; AfterInstall: Unpack('7z.exe', 'e -y -oocr tesseract-package.exe *.dll tesseract.exe')
Source: "{tmp}\ffmpeg\*"; DestDir: "{app}\bin\tools\ffmpeg"; ExternalSize: 447000000; Flags: external ignoreversion
Source: "{tmp}\poppler-25.07.0\Library\bin\*"; DestDir: "{app}\bin\tools\poppler\bin"; ExternalSize: 45000000; Flags: external ignoreversion
Source: "{tmp}\poppler-25.07.0\share\*"; DestDir: "{app}\bin\tools\poppler\share"; ExternalSize: 15000000; Flags: external ignoreversion recursesubdirs
Source: "{tmp}\ocr\*"; DestDir: "{app}\bin\tools\ocr"; ExternalSize: 180000000; Flags: external ignoreversion
Source: "{#Stage}\bin\msvcp*.dll"; DestDir: "{app}\bin\tools\poppler\bin"; Flags: ignoreversion
Source: "{#Stage}\bin\vcruntime*.dll"; DestDir: "{app}\bin\tools\poppler\bin"; Flags: ignoreversion
Source: "{#Stage}\bin\*"; DestDir: "{app}\bin"; Flags: ignoreversion recursesubdirs
Source: "{#Stage}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs
Source: "{#Stage}\gemma2\*.gguf"; DestDir: "{app}\gemma2"; Flags: ignoreversion nocompression
Source: "{#Stage}\gemma2\runtime\*"; DestDir: "{app}\gemma2\runtime"; Flags: ignoreversion recursesubdirs
[Icons]
Name: "{userprograms}\RustyFiles with Fieldglass Beta"; Filename: "{app}\bin\fieldglass.exe"; Parameters: "--launch ""{app}\bin\rustyfiles.exe"""; WorkingDir: "{app}\bin"; IconFilename: "{app}\bin\rustyfiles.exe"
[Run]
Filename: "{app}\bin\fieldglass.exe"; Parameters: "--launch ""{app}\bin\rustyfiles.exe"""; Description: "Open RustyFiles with Fieldglass Beta"; Flags: nowait postinstall skipifsilent
[Code]
procedure Unpack(Tool, Args: String);
var Status: Integer;
begin
  if not Exec(ExpandConstant('{tmp}\') + Tool, Args, ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, Status) or (Status <> 0) then
    RaiseException('Decoder extraction failed. Check available disk space and retry.');
end;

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
