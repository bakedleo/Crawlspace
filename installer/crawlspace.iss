; Crawlspace per-user installer (Inno Setup 6). Built by tools/release.ps1:
;   ISCC.exe /DAppVer=1.0.0 /DSrcDir=..\dist\stage /DOutDir=..\dist installer\crawlspace.iss
; No admin rights: installs to %LocalAppData%\Programs\Crawlspace.

#ifndef AppVer
  #define AppVer "0.0.0"
#endif
#ifndef FileVer
  #define FileVer "0.0.0"
#endif
#ifndef SrcDir
  #define SrcDir "..\dist\stage"
#endif
#ifndef OutDir
  #define OutDir "..\dist"
#endif

[Setup]
AppId={{C20706E6-D810-42CC-BAA9-0D2F5E752ABD}
AppName=Crawlspace
AppVersion={#AppVer}
AppVerName=Crawlspace {#AppVer}
AppPublisher=Zehner Software
AppPublisherURL=https://github.com/bakedleo/Crawlspace
AppSupportURL=https://github.com/bakedleo/Crawlspace/issues
AppUpdatesURL=https://github.com/bakedleo/Crawlspace/releases
VersionInfoVersion={#FileVer}
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=
DefaultDirName={userpf}\Crawlspace
DisableProgramGroupPage=yes
DisableDirPage=auto
DefaultGroupName=Crawlspace
OutputDir={#OutDir}
OutputBaseFilename=crawlspace-setup-x64
SetupIconFile=..\assets\crawlspace.ico
UninstallDisplayIcon={app}\Crawlspace.exe
UninstallDisplayName=Crawlspace
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern dynamic
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
CloseApplications=force
RestartApplications=no
; the installed LICENSE also has the licences of the libraries, too long for this page
LicenseFile=..\LICENSE

[Messages]
; Inno Setup's own choices and headings, in title case like the app.
LicenseAccepted=I &Accept the Agreement
LicenseNotAccepted=I &Do Not Accept the Agreement
ReadyMemoDir=Destination Location:
ReadyMemoTasks=Additional Tasks:
CloseApplications=&Automatically Close the Applications
DontCloseApplications=&Do Not Close the Applications
YesRadio=&Yes, Restart the Computer Now
NoRadio=&No, I Will Restart the Computer Later

[Tasks]
Name: "startup"; Description: "Start with Windows"; GroupDescription: "Options:"
Name: "desktopicon"; Description: "Create a Desktop Shortcut"; GroupDescription: "Options:"; Flags: unchecked

[Files]
Source: "{#SrcDir}\Crawlspace.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SrcDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Crawlspace"; Filename: "{app}\Crawlspace.exe"; Comment: "Proxmox Machines and Ubuntu Servers"
Name: "{userdesktop}\Crawlspace"; Filename: "{app}\Crawlspace.exe"; Tasks: desktopicon

[Registry]
; Same value the app writes from Settings > General > Start with Windows.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Crawlspace"; ValueData: """{app}\Crawlspace.exe"" --autostart"; Tasks: startup; Flags: uninsdeletevalue

[Run]
Filename: "{app}\Crawlspace.exe"; Description: "Start Crawlspace Now"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/IM Crawlspace.exe /F"; Flags: runhidden; RunOnceId: "StopCrawlspace"

[UninstallDelete]
Type: filesandordirs; Name: "{app}\*.old"
Type: filesandordirs; Name: "{localappdata}\Crawlspace\icons"
Type: dirifempty; Name: "{app}"

[Code]
// Ends the running copy, also one that was started from another folder. A copy that is in the middle of something on a
// server says so, and Setup waits. (Earlier ones do not know the question, and are just closed.)
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Tray: HWND;
  I, Code: Integer;
begin
  Result := '';
  Tray := FindWindowByClassName('CrawlspaceTray');
  if Tray = 0 then
    exit;
  // WM_LEAVE in src/app/tray.rs
  if SendMessage(Tray, 32780, 0, 0) = 1 then
  begin
    Result := 'Crawlspace is still working on a server. Wait until it is done, then go back and click Install again.';
    exit;
  end;
  for I := 1 to 50 do
  begin
    if FindWindowByClassName('CrawlspaceTray') = 0 then
      break;
    Sleep(100);
  end;
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/IM Crawlspace.exe /F', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  // Unticking "start with Windows" on a re-install removes an older entry too.
  if (CurStep = ssPostInstall) and not WizardIsTaskSelected('startup') then
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Crawlspace');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Crawlspace');
    if not UninstallSilent then
      if MsgBox('Keep your Crawlspace settings (connections, tokens, defaults for new servers)?' + #13#10 + #13#10 +
                'Choose Yes if you might install Crawlspace again.', mbConfirmation, MB_YESNO) = IDNO then
      begin
        DelTree(ExpandConstant('{userappdata}\Crawlspace'), True, True, True);
        DelTree(ExpandConstant('{localappdata}\Crawlspace'), True, True, True);
      end;
  end;
end;
