#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
; Fixed AppId: never change it, or upgrades install side by side and the old uninstaller is orphaned.
AppId={{579C78EB-83FA-4442-8C8F-6BDCDAC4C509}
AppName=Respawn
AppVersion={#AppVersion}
AppPublisher=duchuynguyen93
AppPublisherURL=https://github.com/duchuynguyen93/respawn
DefaultDirName={autopf}\Respawn
DefaultGroupName=Respawn
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=..\crates\respawn-app\assets\icon\respawn.ico
UninstallDisplayIcon={app}\respawn.exe
OutputDir=..\dist
OutputBaseFilename=respawn-{#AppVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
; Same name as MUTEX_NAME in crates/respawn-win/src/single_instance.rs. Setup and uninstall ask
; the user to close a running Respawn before touching the exe.
AppMutex=Local\Respawn.SingleInstance

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\respawn.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Respawn"; Filename: "{app}\respawn.exe"
Name: "{autodesktop}\Respawn"; Filename: "{app}\respawn.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\respawn.exe"; Description: "{cm:LaunchProgram,Respawn}"; Flags: nowait postinstall skipifsilent

[Code]
// "Start with Windows" writes HKCU\...\Run\Respawn (crates/respawn-win/src/autostart.rs).
// Remove it on uninstall so Windows does not try to launch a deleted exe.
// User data (%LOCALAPPDATA%\Respawn) and save backups (Documents\Respawn Backups) are kept.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Respawn');
end;
