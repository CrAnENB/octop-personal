; Octop Desktop (Windows client) installer — Inno Setup 6+
;
; Bundles the Electron shell (Octop.exe), the Rust sidecar (resources\bin\octop-api.exe)
; and the built dashboard (resources\dashboard). User data stays in %USERPROFILE%\.octop
; and is kept across upgrades/uninstalls.

#define AppName "Octop Desktop"
#define AppVersion "1.18.0"
#define AppPublisher "octop contributors"
#define AppExeName "Octop.exe"
#define LauncherName "start-octop.cmd"

[Setup]
AppId={{7F3C2E4B-9D1A-4C36-9B9C-5E2A61B4C7D1}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={localappdata}\Programs\Octop
; Always use the documented default directory. Earlier verification installs
; used temporary /DIR overrides; UsePreviousAppDir=yes would silently reuse one
; of those (e.g. a Temp or scratch path) on every later upgrade.
UsePreviousAppDir=no
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\..\dist
OutputBaseFilename=OctopDesktop-Personal-Setup-{#AppVersion}-win64
SetupIconFile=..\..\desktop\src\resources\icon.ico
UninstallDisplayIcon={app}\{#AppExeName}
Compression=lzma2/fast
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableReadyPage=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[InstallDelete]
; Leftovers from the 1.0.x (server-era) layout: the sidecar and dashboard used to
; live at the app root. Personal edition 1.1.0 uses resources\bin and
; resources\dashboard, so drop the obsolete copies on upgrade.
Type: filesandordirs; Name: "{app}\dashboard"
Type: files; Name: "{app}\octop-api.exe"
Type: files; Name: "{app}\octop-rs.exe"
Type: filesandordirs; Name: "{app}\resources\app\Cache"
; Personal edition ships a lightweight dashboard (index.html + assets/app.{js,css,img});
; drop the whole old upstream dashboard (monaco, fonts, experts, hashed bundles, PWA files).
Type: filesandordirs; Name: "{app}\resources\dashboard"

[Files]
Source: "..\..\dist\client\Octop-win-x64\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#LauncherName}"; WorkingDir: "{app}"; IconFilename: "{app}\{#AppExeName}"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#LauncherName}"; WorkingDir: "{app}"; IconFilename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#LauncherName}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Runtime caches created next to the executable; user data under %USERPROFILE%\.octop is kept.
Type: filesandordirs; Name: "{app}\resources\app\Cache"
