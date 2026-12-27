[Setup]
AppId=dev.nori.desktop
AppName=nori
AppVersion={#NoriVersion}
AppPublisher=nori
AppPublisherURL=https://github.com/norifm/nori
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DefaultDirName={localappdata}\Programs\nori
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\nori-desktop.exe
SetupIconFile=..\..\docs\brand\nori.ico
WizardStyle=modern

[Files]
Source: "{#Stage}\*"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\nori"; Filename: "{app}\nori-desktop.exe"; WorkingDir: "{app}"

[Registry]
; Pairing codes and jam invitations (nori://…) open in nori, as a second launch that hands the link over.
Root: HKCU; Subkey: "Software\Classes\nori"; ValueType: string; ValueName: ""; ValueData: "URL:nori"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\nori"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\nori\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\nori-desktop.exe,0"
Root: HKCU; Subkey: "Software\Classes\nori\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\nori-desktop.exe"" ""%1"""

[INI]
; The portable ZIP has the same executable but no installation to upgrade.
Filename: "{app}\nori-install.ini"; Section: "Install"; Key: "Version"; String: "{#NoriVersion}"; Flags: uninsdeleteentry uninsdeletesectionifempty

[UninstallDelete]
Type: files; Name: "{app}\nori-install.ini"
Type: files; Name: "{app}\nori-update\setup.exe"
Type: dirifempty; Name: "{app}\nori-update"

[Run]
Filename: "{app}\nori-desktop.exe"; WorkingDir: "{app}"; Flags: nowait; Check: Updating

[Code]
function OpenProcess(Access: Cardinal; Inherit: Boolean; Pid: Cardinal): THandle;
  external 'OpenProcess@kernel32.dll stdcall';
function WaitForSingleObject(Process: THandle; Milliseconds: Cardinal): Cardinal;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';

function Updating: Boolean;
begin
  Result := ExpandConstant('{param:NORIUPDATE|}') <> '';
end;

function InitializeSetup: Boolean;
var
  Watcher: THandle;
begin
  Result := True;
  if not Updating then Exit;
  { The watcher holds the same exe open until the player has saved its queue and exited. }
  Watcher := OpenProcess($00100000, False, StrToInt(ExpandConstant('{param:NORIUPDATE|0}')));
  if Watcher <> 0 then begin
    Result := WaitForSingleObject(Watcher, 60000) = 0;
    CloseHandle(Watcher);
  end;
end;
