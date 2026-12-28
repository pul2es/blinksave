; Installer of Blinksave, for Inno Setup 6. scripts\release.ps1 builds it and names the program,
; its version and the folder to write to.

#define Name "Blinksave"
#define Assets SourcePath + "..\crates\app\assets"
#ifndef Exe
  #error Run scripts\release.ps1
#endif

[Setup]
; Never change AppId: an update finds the installed app by it.
AppId={{E77D3EBD-402F-4627-BD20-E23A66E1D9B8}
AppName={#Name}
AppVersion={#Version}
AppVerName={#Name} {#Version}
AppPublisher=The Blinksave contributors
VersionInfoVersion={#Version}
; The current user only, no administrator rights. The app replaces itself in this folder.
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\{#Name}
DisableProgramGroupPage=yes
DisableDirPage=auto
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; The running app holds this name. Setup asks to close it and waits. It never closes the app
; itself, so no download is cut off.
AppMutex=Local\Blinksave
CloseApplications=no
SetupIconFile={#Assets}\app.ico
UninstallDisplayIcon={app}\blinksave.exe
UninstallDisplayName={#Name}
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir={#Out}
OutputBaseFilename=Blinksave-Setup

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#Exe}"; DestDir: "{app}"; DestName: "blinksave.exe"; Flags: ignoreversion
Source: "{#SourcePath}..\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourcePath}..\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Assets}\THIRD-PARTY.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; The app gives Windows the same ID, so a pinned icon and the window are one.
Name: "{autoprograms}\{#Name}"; Filename: "{app}\blinksave.exe"; AppUserModelID: "{#Name}"
Name: "{autodesktop}\{#Name}"; Filename: "{app}\blinksave.exe"; AppUserModelID: "{#Name}"; Tasks: desktopicon

[Registry]
; The app names itself there when it shows its first notification.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#Name}"; Flags: dontcreatekey uninsdeletekey

[Run]
Filename: "{app}\blinksave.exe"; Description: "{cm:LaunchProgram,{#Name}}"; Flags: nowait postinstall skipifsilent

[InstallDelete]
; What an update that was cut off left behind. The version installed now is the one that counts.
Type: files; Name: "{app}\blinksave.old.exe"
Type: files; Name: "{app}\blinksave.new.exe"
Type: files; Name: "{app}\blinksave.bad.exe"

[UninstallDelete]
; What the app's own updates leave behind.
Type: files; Name: "{app}\blinksave.old.exe"
Type: files; Name: "{app}\blinksave.new.exe"
Type: files; Name: "{app}\blinksave.bad.exe"

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Data: String;
begin
  if CurUninstallStep <> usPostUninstall then
    Exit;
  { Tools, pictures, updates and unfinished downloads: nothing that the user made. }
  DelTree(ExpandConstant('{localappdata}\{#Name}'), True, True, True);
  Data := ExpandConstant('{userappdata}\{#Name}');
  { A silent uninstall asks nothing and keeps them. }
  if DirExists(Data) and not UninstallSilent and (MsgBox(
      'Keep your settings and history?' + #13#10#13#10 +
      'The videos you saved stay in any case.',
      mbConfirmation, MB_YESNO) = IDNO) then
    DelTree(Data, True, True, True);
end;
