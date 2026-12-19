#ifndef MyAppVersion
  #define MyAppVersion "2.0.3"
#endif
#define MyAppName "Quota"
#define MyAppExeName "Quota.exe"
; 记录构建时的主程序摘要，安装文件被延迟替换时不能误记为已完成更新。
#define MyAppExeSHA256 GetSHA256OfFile(AddBackslash(SourcePath) + "..\..\dist\Quota\Quota.exe")

[Setup]
AppId={{6CF354B5-80AE-48BF-AFC5-890BDA5D8862}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher=Quota
; 新仓库地址待定：按决策不保留上游外链。


DefaultDirName={localappdata}\Programs\Quota
DefaultGroupName=Quota
PrivilegesRequired=lowest
UsePreviousAppDir=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist-installer
OutputBaseFilename=Quota-Setup-v{#MyAppVersion}-x64
SetupIconFile=..\..\assets\Quota.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
DisableProgramGroupPage=yes

[Languages]
Name: "chinesesimplified"; MessagesFile: "languages\ChineseSimplified.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "japanese"; MessagesFile: "compiler:Languages\Japanese.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: checkedonce

[Files]
; 只安装 Tauri 已内嵌前端的主程序，保留旧版数据目录和独立扩展。
Source: "..\..\dist\Quota\Quota.exe"; DestDir: "{app}"; Flags: ignoreversion

[InstallDelete]
; 旧试用包误带入了第三方 ICU。普通覆盖安装不会删除遗留 DLL，必须清理这些精确路径，不能触碰 data。
Type: files; Name: "{app}\_internal\icuuc.dll"
Type: files; Name: "{app}\_internal\icuin.dll"
Type: files; Name: "{app}\_internal\icu.dll"
Type: files; Name: "{app}\_internal\icudt78.dll"

[Icons]
Name: "{userdesktop}\Quota"; Filename: "{app}\{#MyAppExeName}"; WorkingDir: "{app}"; IconFilename: "{app}\{#MyAppExeName}"; Tasks: desktopicon
Name: "{group}\Quota"; Filename: "{app}\{#MyAppExeName}"; WorkingDir: "{app}"
Name: "{group}\卸载 Quota"; Filename: "{uninstallexe}"

[UninstallDelete]
Type: files; Name: "{userstartup}\Quota.lnk"
Type: files; Name: "{app}\.quota-install-receipt"
Type: files; Name: "{app}\.tokenmeter-install-receipt"

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent; Check: not IsUpdateMode
; 自动更新成功后只由安装器重启一次，避免主程序与外部更新进程重复启动。
Filename: "{app}\{#MyAppExeName}"; Flags: nowait skipifdoesntexist; Check: IsUpdateMode

[Code]
procedure CurStepChanged(CurStep: TSetupStep);
var
  ReceiptPath: String;
  ReceiptText: AnsiString;
begin
  ReceiptPath := ExpandConstant('{app}\.quota-install-receipt');
  if CurStep = ssInstall then
    DeleteFile(ReceiptPath)
  else if CurStep = ssPostInstall then
  begin
    try
      // 只有安装后的主程序与本安装包一致时才写入记录，失败时保留旧版检查方式。
      if CompareText(GetSHA256OfFile(ExpandConstant('{app}\{#MyAppExeName}')), '{#MyAppExeSHA256}') = 0 then
      begin
        ReceiptText := AnsiString('{#MyAppVersion}' + #13#10 +
          GetSHA256OfFile(ExpandConstant('{srcexe}')) + #13#10 + '{#MyAppExeSHA256}' + #13#10);
        if not SaveStringToFile(ReceiptPath, ReceiptText, False) then
        begin
          DeleteFile(ReceiptPath);
          Log('Could not write update installation receipt');
        end;
      end;
    except
      DeleteFile(ReceiptPath);
      Log('Could not record update installation receipt: ' + GetExceptionMessage);
    end;
  end;
end;

function IsUpdateMode: Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
  begin
    if CompareText(ParamStr(I), '/QUOTAUPDATE') = 0 then
    begin
      Result := True;
      Exit;
    end;
  end;
end;
