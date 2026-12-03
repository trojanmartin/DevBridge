; DevBridge Windows installer.
;
; Compile from the repository root with Inno Setup 6:
;   ISCC.exe /DVersion=0.2.0 scripts\installer-windows.iss
;
; scripts\package-windows-installer.ps1 supplies the version and checks the build inputs.

#ifndef Version
  #define Version "0.0.0"
#endif

#define AppName "DevBridge"
#define AppPublisher "trojanmartin"
#define AppExeName "DevBridge.exe"
#define AppSourceExe "..\target\release\devbridge.exe"
#define AppIcon "..\assets\icon.ico"

[Setup]
AppId={{B5E6D8B7-6A2C-4A1E-9C8F-3B0D6F2A7C41}
AppName={#AppName}
AppVersion={#Version}
AppVerName={#AppName} {#Version}
AppPublisher={#AppPublisher}
AppPublisherURL=https://github.com/trojanmartin/DevBridge
AppSupportURL=https://github.com/trojanmartin/DevBridge/issues
AppUpdatesURL=https://github.com/trojanmartin/DevBridge/releases
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64
ArchitecturesInstallIn64BitMode=x64
OutputDir=..\dist
OutputBaseFilename=DevBridge-{#Version}-windows-x64-setup
SetupIconFile={#AppIcon}
UninstallDisplayIcon={app}\DevBridge.ico
UninstallDisplayName={#AppName} {#Version}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
VersionInfoProductName={#AppName}
VersionInfoCompany={#AppPublisher}
VersionInfoDescription=DevBridge Windows installer

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional shortcuts:"; Flags: unchecked

[Files]
Source: {#AppSourceExe}; DestDir: "{app}"; DestName: "{#AppExeName}"; Flags: ignoreversion
Source: {#AppIcon}; DestDir: "{app}"; DestName: "DevBridge.ico"; Flags: ignoreversion
Source: "..\dist\DevBridge-{#Version}-windows-x64\README-WINDOWS.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExeName}"; IconFilename: "{app}\DevBridge.ico"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; IconFilename: "{app}\DevBridge.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExeName}"; Description: "Launch {#AppName}"; Flags: nowait postinstall skipifsilent

[Registry]
Root: HKCU; Subkey: "Software\Classes\devbridge"; ValueType: string; ValueName: ""; ValueData: "URL:DevBridge Protocol"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\devbridge"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\devbridge\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\DevBridge.ico,0"
Root: HKCU; Subkey: "Software\Classes\devbridge\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExeName}"" ""%1"""
