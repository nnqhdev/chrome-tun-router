#define MyAppVersion GetEnv("APP_VERSION")
#if MyAppVersion == ""
  #define MyAppVersion "0.1.0"
#endif

[Setup]
AppId={{7E8B62D0-5C14-4F90-9A11-3F5D149E2A01}
AppName=Chrome TUN Router
AppVersion={#MyAppVersion}
AppPublisher=nnqhdev
AppPublisherURL=https://github.com/nnqhdev/chrome-tun-router
DefaultDirName={localappdata}\Programs\Chrome TUN Router
DefaultGroupName=Chrome TUN Router
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=..\..\assets\app.ico
UninstallDisplayIcon={app}\Chrome TUN Router.exe
OutputDir=..\..\dist
OutputBaseFilename=Chrome-TUN-Router-Windows-x64-Setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=force
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "..\..\dist\windows-stage\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Chrome TUN Router"; Filename: "{app}\Chrome TUN Router.exe"
Name: "{autodesktop}\Chrome TUN Router"; Filename: "{app}\Chrome TUN Router.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\Chrome TUN Router.exe"; Description: "{cm:LaunchProgram,Chrome TUN Router}"; Flags: nowait postinstall skipifsilent
