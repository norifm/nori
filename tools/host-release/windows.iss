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
