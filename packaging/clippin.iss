; ClipPin Inno Setup 6 Installer Script
; 编译命令示例: ISCC.exe /DAppVersion=0.4.0 packaging\clippin.iss

#ifndef AppVersion
  #define AppVersion "0.4.0"
#endif

#define AppName "ClipPin"
#define AppPublisher "ClipPin"
#define AppExeName "ClipPin.exe"

[Setup]
AppId={{7B2B92C4-3F4E-4B18-8E65-8C9A4C5E7D21}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
AllowNoIcons=yes
LicenseFile=..\THIRD-PARTY-NOTICES.md
OutputDir=..\dist
OutputBaseFilename=ClipPin-{#AppVersion}-win64-setup
SetupIconFile=..\icon\ClipPin.ico
UninstallDisplayIcon={app}\{#AppExeName}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
CloseApplications=force
CloseApplicationsFilter=*.exe
RestartApplications=no
MinVersion=10.0.17763

[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加选项:"; Flags: unchecked
Name: "autostart"; Description: "登录 Windows 时自动启动 ClipPin"; GroupDescription: "附加选项:"

[Files]
Source: "..\target\release\ClipPin.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\clippin-panel.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\target\release\clippin-overlay.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\target\release\clippin-pin.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\target\release\clippin-ocr.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\target\release\clippin-save.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\THIRD-PARTY-NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\vendor\ocr\*"; DestDir: "{app}\ocr"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Comment: "剪贴板管理 + 截图贴图二合一"
Name: "{group}\{#AppName} 设置"; Filename: "{app}\bin\clippin-panel.exe"; Parameters: "--settings"
Name: "{group}\卸载 {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "ClipPin"; ValueData: """{app}\{#AppExeName}"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\{#AppExeName}"; Description: "立即启动 {#AppName}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; 卸载前优雅退出后台常驻进程（用户数据 %APPDATA%\ClipPin 默认保留，不会误删历史）
Filename: "{cmd}"; Parameters: "/C taskkill /IM ClipPin.exe /F >NUL 2>&1 & taskkill /IM clippin-daemon.exe /F >NUL 2>&1 & taskkill /IM clippin-panel.exe /F >NUL 2>&1 & taskkill /IM clippin-overlay.exe /F >NUL 2>&1 & taskkill /IM clippin-pin.exe /F >NUL 2>&1 & taskkill /IM clippin-ocr.exe /F >NUL 2>&1 & taskkill /IM clippin-save.exe /F >NUL 2>&1"; Flags: runhidden; RunOnceId: "StopClipPinDaemon"

[Code]
procedure StopRunningClipPin();
var
  ResultCode: Integer;
begin
  Exec(ExpandConstant('{cmd}'),
    '/C taskkill /F /IM ClipPin.exe /IM clippin-daemon.exe /IM clippin-panel.exe /IM clippin-overlay.exe /IM clippin-pin.exe /IM clippin-ocr.exe /IM clippin-save.exe /IM RapidOCR-json.exe >NUL 2>&1',
    '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(350);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRunningClipPin();
  Result := '';
end;

function InitializeUninstall(): Boolean;
begin
  StopRunningClipPin();
  Result := True;
end;
