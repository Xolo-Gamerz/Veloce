#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
[Setup]
AppId=Veloce.Xolo-Gamerz
AppName=Veloce
AppVersion={#AppVersion}
AppPublisher=Veloce
AppPublisherURL=https://github.com/Xolo-Gamerz/Veloce
DefaultDirName={localappdata}\Programs\Veloce
DefaultGroupName=Veloce
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=dist
OutputBaseFilename=VeloceSetup
SetupIconFile=veloce.ico
UninstallDisplayIcon={app}\veloce.exe
Compression=lzma2/fast
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
DisableProgramGroupPage=yes
[Tasks]
Name: desktopicon; Description: "Create a desktop shortcut"; Flags: unchecked
[Files]
Source: "payload\veloce.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "payload\VeloceDesktop.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{tmp}\yt-dlp.exe"; DestDir: "{app}"; Flags: external ignoreversion
Source: "{tmp}\qjs.exe"; DestDir: "{app}"; Flags: external ignoreversion
Source: "DEPENDENCIES.txt"; DestDir: "{app}"; Flags: ignoreversion
[Icons]
Name: "{autoprograms}\Veloce"; Filename: "{app}\VeloceDesktop.exe"; WorkingDir: "{app}"; IconFilename: "{app}\veloce.exe"
Name: "{autodesktop}\Veloce"; Filename: "{app}\VeloceDesktop.exe"; WorkingDir: "{app}"; IconFilename: "{app}\veloce.exe"; Tasks: desktopicon
[Run]
Filename: "{app}\VeloceDesktop.exe"; Description: "Launch Veloce"; Flags: nowait postinstall skipifsilent
[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  try
    DownloadTemporaryFile('https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.06/yt-dlp.exe', 'yt-dlp.exe', 'ac8abef21e2c2a6a341cff7969b05497aad40390b22beb5ab1bd1cdcf8792df5', nil);
    DownloadTemporaryFile('https://github.com/quickjs-ng/quickjs/releases/download/v0.18.0/qjs-windows-x86_64.exe', 'qjs.exe', 'ff03398d74ea6e6bd3a8e58058f7003225abcac229d7d57775b7aaae812a49c7', nil);
  except
    Result := 'Could not download or verify playback dependencies: ' + GetExceptionMessage;
  end;
end;
