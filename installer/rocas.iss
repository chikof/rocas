; The Windows installer, built with Inno Setup 6:
;   iscc /DVersion=3.1.0 /DX64=<folder> /DArm64=<folder> installer\rocas.iss
; Each folder holds rocas.exe and rocasw.exe for that kind of processor.
;
; It installs for one user and asks for no administrator rights, so that rocas
; can update itself. Settings and rules live elsewhere and survive both an
; update and an uninstall.

[Setup]
AppId={{6E3C2B0B-0F0F-4C7B-9C55-1B1E6A5D7C41}
AppName=Rocas
AppVersion={#Version}
AppPublisher=chikof
AppPublisherURL=https://github.com/chikof/rocas
AppSupportURL=https://github.com/chikof/rocas/issues
VersionInfoVersion={#Version}
DefaultDirName={localappdata}\Programs\Rocas
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible or arm64
ArchitecturesInstallIn64BitMode=x64compatible or arm64
MinVersion=10.0
LicenseFile=..\LICENSE
SetupIconFile=..\crates\rocas\assets\rocas.ico
UninstallDisplayIcon={app}\rocas.exe
; rocas updates itself, so a version here would soon be wrong.
UninstallDisplayName=Rocas
OutputDir=..\target\installer
OutputBaseFilename=rocas-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; What was chosen the last time may have been changed in rocas since; an
; update does not ask for starting at sign-in again.
UsePreviousTasks=no
; Rocas is asked to stop below; Windows could only kill it.
CloseApplications=no

[Tasks]
Name: "autostart"; Description: "Start Rocas when I sign in"; Check: NewInstall
Name: "ffmpeg"; Description: "ffmpeg, to convert videos, music and pictures (large download)"; GroupDescription: "Also install these free programs:"; Flags: unchecked; Check: HasWinget
Name: "ytdlp"; Description: "yt-dlp, to download from video and music sites"; GroupDescription: "Also install these free programs:"; Flags: unchecked; Check: HasWinget

[Files]
Source: "{#X64}\rocas.exe"; DestDir: "{app}"; Flags: ignoreversion; Check: not IsArm64
Source: "{#X64}\rocasw.exe"; DestDir: "{app}"; Flags: ignoreversion; Check: not IsArm64
Source: "{#Arm64}\rocas.exe"; DestDir: "{app}"; Flags: ignoreversion; Check: IsArm64
Source: "{#Arm64}\rocasw.exe"; DestDir: "{app}"; Flags: ignoreversion; Check: IsArm64

[Icons]
Name: "{autoprograms}\Rocas"; Filename: "{app}\rocasw.exe"; IconFilename: "{app}\rocas.exe"; Comment: "Rocas settings"

[Run]
Filename: "{app}\rocas.exe"; Parameters: "autostart on"; Flags: runhidden; Tasks: autostart
Filename: "winget.exe"; Parameters: "install --id Gyan.FFmpeg --exact --source winget --silent --accept-source-agreements --accept-package-agreements --disable-interactivity"; StatusMsg: "Installing ffmpeg. This can take a few minutes."; Flags: runhidden; Tasks: ffmpeg
Filename: "winget.exe"; Parameters: "install --id yt-dlp.yt-dlp --exact --source winget --silent --accept-source-agreements --accept-package-agreements --disable-interactivity"; StatusMsg: "Installing yt-dlp."; Flags: runhidden; Tasks: ytdlp
Filename: "{app}\rocasw.exe"; Parameters: "--config ""{userappdata}\rocas\rocas.toml"""; Flags: nowait
Filename: "{app}\rocasw.exe"; Description: "Choose what Rocas sorts"; Flags: postinstall nowait skipifsilent

[UninstallRun]
Filename: "{app}\rocas.exe"; Parameters: "quit"; Flags: runhidden; RunOnceId: "quit"
; The settings window is a rocas.exe too.
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM rocas.exe"; Flags: runhidden; RunOnceId: "kill"
Filename: "{app}\rocas.exe"; Parameters: "autostart off"; Flags: runhidden; RunOnceId: "autostart"

[UninstallDelete]
; Left by an update.
Type: files; Name: "{app}\rocas.exe.old"

[Code]
function HasWinget: Boolean;
begin
  Result := FileExists(ExpandConstant('{localappdata}\Microsoft\WindowsApps\winget.exe'));
end;

function NewInstall: Boolean;
begin
  Result := not FileExists(ExpandConstant('{localappdata}\Programs\Rocas\unins000.exe'));
end;

{ An older Rocas has to end before its program can be replaced. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Result := '';
  if FileExists(ExpandConstant('{app}\rocas.exe')) then
    if not Exec(ExpandConstant('{app}\rocas.exe'), 'quit', '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
      Result := 'Rocas is still busy with a file. Quit it with the icon next to the clock, then try again.';
  { What is left: an open settings window, and a rocas before 3.1 from another
    folder, which cannot be asked and would go on with the old rules. }
  if Result = '' then
    Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM rocas.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;
