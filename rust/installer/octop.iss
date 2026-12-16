; Octop Windows installer (Inno Setup 6).
; Build: "C:\Program Files (x86)\Inno Setup 6\ISCC.exe" rust\installer\octop.iss
; Expects: rust\target\release\octop-api.exe, rust\target\release\octop-rs.exe
;          and src\octop\dashboard (built via `npm run build` in dashboard/).

#define AppName "Octop"
#define AppVersion "1.0.3"
#define AppPublisher "Octop"
#define AppExeName "octop-api.exe"

[Setup]
AppId={{7B2E4C1A-9D3F-4F6B-A1C2-5E8D0F3B6A47}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={autopf}\Octop
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
; Per-user install: no elevation prompt, installs under %LOCALAPPDATA%\Programs\Octop.
PrivilegesRequired=lowest
OutputDir=..\..\dist
OutputBaseFilename=OctopSetup-{#AppVersion}-win64
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayName={#AppName}
UninstallDisplayIcon={app}\{#AppExeName}
VersionInfoVersion=1.0.3.0
VersionInfoProductName={#AppName}
VersionInfoDescription=Octop control plane installer

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional icons:"; Flags: unchecked

[Files]
Source: "..\target\release\octop-api.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\octop-rs.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\src\octop\dashboard\*"; DestDir: "{app}\dashboard"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "start-octop.cmd"; DestDir: "{app}"; Flags: ignoreversion
Source: "README.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\start-octop.cmd"; WorkingDir: "{app}"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\start-octop.cmd"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\start-octop.cmd"; Description: "Launch {#AppName} (http://127.0.0.1:8088)"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}\dashboard"
