; Stable AppId: the SAME installer installs fresh and upgrades in place.
#ifndef AppVersion
  #error AppVersion must be supplied by build_installer.py
#endif
[Setup]
AppId={{70CD5DF5-2577-42CC-AD73-24419C907568}
AppName=Jira Overlay
AppVersion={#AppVersion}
AppPublisher=Jira Overlay contributors
AppPublisherURL=https://github.com/p3n1cillin/Jira-Overlay
AppSupportURL=https://github.com/p3n1cillin/Jira-Overlay/issues
DefaultDirName={localappdata}\Programs\JiraOverlay
DefaultGroupName=Jira Overlay
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
DisableProgramGroupPage=yes
DisableDirPage=yes
DisableWelcomePage=yes
DirExistsWarning=no
UsePreviousAppDir=yes
; Settings can change startup after installation; use the live Run entry.
UsePreviousTasks=no
SetupMutex=Local\JiraOverlaySetup
OutputDir={#OutputDir}
OutputBaseFilename=JiraOverlay-{#AppVersion}-Setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=no
RestartApplications=no
UninstallDisplayName=Jira Overlay
#ifdef Native
UninstallDisplayIcon={app}\JiraOverlay.exe
SetupIconFile={#SourcePath}..\rust\crates\jira-overlay\assets\app.ico
#else
UninstallDisplayIcon={app}\runtime\pythonw.exe
#endif
VersionInfoVersion={#AppVersion}
; One click: no licence, task, ready or finished page. Setup closes a running
; copy itself, installs over it and starts it again (see RelaunchApplication).
DisableReadyPage=yes
DisableFinishedPage=yes
Uninstallable=yes
SetupLogging=yes
UninstallLogging=yes

[Tasks]
Name: startup; Description: "Start Jira Overlay and the learner when I sign in"; Flags: unchecked
Name: importlegacy; Description: "Import settings from a separate old ZIP folder (optional)"; Flags: unchecked; Check: CanImportLegacy

#ifdef Native
[InstallDelete]
; Upgrading a Python installation in place: retire its private runtime and
; code. Only program files are listed; settings, models, history, reports and
; backups are never touched. app_release.py is reinstalled as a version marker.
Type: filesandordirs; Name: "{app}\runtime"
Type: filesandordirs; Name: "{app}\__pycache__"
Type: files; Name: "{app}\*.pyw"
Type: files; Name: "{app}\*.py"
Type: files; Name: "{app}\launch.bat"
Type: files; Name: "{app}\setup.bat"
Type: files; Name: "{app}\setup.ps1"
Type: files; Name: "{app}\update.bat"
Type: files; Name: "{app}\requirements.txt"
; Trusted update keys come only from the build being installed: a build
; without update-signing.pub leaves automatic installation off (notify-only).
Type: files; Name: "{app}\update-signing.pub"

#endif
[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs; Excludes: "release-manifest.json"
Source: "{#StageDir}\installer_helper.exe"; Flags: dontcopy

[Icons]
#ifdef Native
; The AppUserModelID lets the native build show toasts as "Jira Overlay".
Name: "{group}\Jira Overlay"; Filename: "{app}\JiraOverlay.exe"; WorkingDir: "{app}"; AppUserModelID: "JiraOverlay"; Check: MakeShortcuts
#else
Name: "{group}\Jira Overlay"; Filename: "{app}\runtime\pythonw.exe"; Parameters: """{app}\launch_installed.pyw"""; WorkingDir: "{app}"; Check: MakeShortcuts
#endif
Name: "{group}\Uninstall Jira Overlay"; Filename: "{uninstallexe}"; Check: MakeShortcuts

[INI]
Filename: "{app}\.jira-overlay-install"; Section: "Install"; Key: "Application"; String: "JiraOverlay"

#ifndef Native
; The native build starts itself from [Code] once setup has finished.
[Run]
Filename: "{app}\runtime\pythonw.exe"; Parameters: """{app}\launch_installed.pyw"""; WorkingDir: "{app}"; Description: "Launch Jira Overlay"; Flags: nowait skipifsilent; Check: LaunchApplication
#endif

[Code]
var
  LegacyPage: TInputDirWizardPage;
  ErrorFile, Helper, InstallRoot: String;
  AlreadyInstalled: Boolean;
  PreparationPage: TOutputProgressWizardPage;
  ShowingPreparation: Boolean;
  StartupSelectionRoot: String;
  RequestedStartup: Boolean;
  PreparedSource: String;
#ifdef Native
  AppsStopped, Relaunched: Boolean;
#endif

function ReadResult(var Value: String): Boolean;
var Data: AnsiString;
begin
  Result := LoadStringFromFile(ErrorFile, Data);
  if Result then Value := UTF8Decode(Data);
end;

function HasFlag(Name: String): Boolean;
var I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/' + Name) = 0 then Result := True;
end;

function MakeShortcuts: Boolean;
begin Result := not HasFlag('NOSHORTCUTS'); end;

function LaunchApplication: Boolean;
begin Result := not HasFlag('NOLAUNCH') and not FileExists(ExpandConstant('{app}\.jira-overlay-security-hold')); end;

#ifdef Native
// /RELAUNCH (the app's signed share update) or a setup someone started
// themselves (not silent): start the apps after a successful install.
// /NOLAUNCH and the security hold always win.
function RelaunchApplication: Boolean;
begin Result := (HasFlag('RELAUNCH') or not WizardSilent) and LaunchApplication; end;

// /UPDATESOURCE="\\server\share\folder" or "X:\folder": the update source preset.
function UpdateSourceValid(Value: String): Boolean;
var I: Integer;
begin
  Result := Value = '';
  if Result then exit;
  if (Length(Value) > 1024) or (Pos('"', Value) > 0) or (Pos('/', Value) > 0) or (Pos('..', Value) > 0) then exit;
  if Length(Value) < 3 then exit;
  for I := 1 to Length(Value) do
    if Ord(Value[I]) < 32 then exit;
  // \\server\share (not \\?\ or \\.\ device paths) or X:\
  if Copy(Value, 1, 2) = '\\' then
    Result := (Copy(Value, 3, 1) <> '?') and (Copy(Value, 3, 1) <> '.')
  else
    Result := (Copy(Value, 2, 2) = ':\') and (Pos(Uppercase(Copy(Value, 1, 1)), 'ABCDEFGHIJKLMNOPQRSTUVWXYZ') > 0);
end;

// Setup run from a published update folder (latest.json and its signature
// sit next to this installer) presets that folder, so a desk that installs
// from its own share gets updates from there without any flag. Never the
// app's own staging folder, and never over an existing preset.
function PublishedFolder: String;
var Src: String;
begin
  Result := '';
  Src := RemoveBackslashUnlessRoot(ExpandConstant('{src}'));
  if FileExists(ExpandConstant('{app}\update_source.txt')) then exit;
  if Pos(Lowercase(AddBackslash(ExpandConstant('{app}'))), Lowercase(AddBackslash(Src))) = 1 then exit;
  if not FileExists(Src + '\latest.json') or not FileExists(Src + '\latest.json.sig') then exit;
  if UpdateSourceValid(Src) then Result := Src;
end;

procedure WriteUpdateSource;
var Value: String;
begin
  Value := ExpandConstant('{param:UPDATESOURCE|}');
  if Value = '' then Value := PublishedFolder;
  if Value = '' then exit; // keep any earlier preset (silent updates pass none)
  if not SaveStringToFile(ExpandConstant('{app}\update_source.txt'), UTF8Encode(Value) + #13#10, False) then
    RaiseException('[JIRA-I140] Cannot write update_source.txt. Program files are installed. Run setup again.');
end;

procedure RelaunchAfterUpdate;
var Code: Integer; Args: String;
begin
  if Relaunched or not RelaunchApplication then exit;
  if not FileExists(InstallRoot + '\JiraOverlay.exe') then exit;
  Relaunched := True;
  // A signed update keeps components the user closed on purpose closed;
  // someone who ran setup themselves wants it running.
  if HasFlag('RELAUNCH') then Args := '--resume' else Args := '';
  if not ExecAsOriginalUser(InstallRoot + '\JiraOverlay.exe', Args, InstallRoot,
    SW_SHOWNORMAL, ewNoWait, Code) then
    Log('Relaunch failed: ' + SysErrorMessage(Code));
end;

// A silent update that failed or was cancelled after Prepare closed the apps:
// start the version that is still installed rather than leave them closed
// until the next sign-in. The hold and /NOLAUNCH still win.
procedure DeinitializeSetup;
begin
  if AppsStopped then RelaunchAfterUpdate;
end;
#endif

function HasExistingLearner(Root: String): Boolean;
begin
  Result := FileExists(Root + '\jira_config.json') or FileExists(Root + '\triage_state.json')
    or FileExists(Root + '\triage_history.jsonl') or FileExists(Root + '\triage_dataset.jsonl')
    or FileExists(Root + '\triage_state.json.bak') or FileExists(Root + '\jira_config.json.bak');
end;

function CanImportLegacy: Boolean;
begin
  Result := not FileExists(WizardDirValue + '\unins000.exe') and not HasExistingLearner(WizardDirValue);
end;

procedure HelperLog(const S: String; const Error, FirstLine: Boolean);
var MessageText, Number: String; Separator, Percent: Integer;
begin
  Log(S);
  if ShowingPreparation then begin
    MessageText := S;
    if Pos('JIRA_PROGRESS|', S) = 1 then begin
      MessageText := Copy(S, 15, Length(S));
      Separator := Pos('|', MessageText);
      if Separator > 0 then begin
        Number := Copy(MessageText, 1, Separator - 1);
        Percent := StrToIntDef(Number, 0);
        PreparationPage.SetProgress(Percent, 100);
        MessageText := Copy(MessageText, Separator + 1, Length(MessageText));
      end;
    end;
    PreparationPage.SetText(MessageText, 'Closing apps, checking folders and verifying personal data. Your old folder is retained.');
  end;
end;

function RunHelper(Action, Source, Script: String; Startup: Boolean): Boolean;
var Args, ErrorText: String; Code: Integer;
begin
  DeleteFile(ErrorFile);
  Args := '-Action ' + Action + ' -Target "' + InstallRoot +
    '" -ResultFile "' + ErrorFile + '" -Version "{#AppVersion}"';
  if Source <> '' then Args := Args + ' -Source "' + Source + '"';
  if Startup then Args := Args + ' -EnableStartup';
#ifdef Native
  if Action = 'Finish' then Args := Args + ' -Native';
#endif
  Result := ExecAndLogOutput(Script,
    Args, '', SW_HIDE, ewWaitUntilTerminated, Code, @HelperLog) and (Code = 0);
  if not Result then begin
    if not ReadResult(ErrorText) then begin
      ErrorText := '[JIRA-I900] Installer helper failed (Windows/helper status ' + IntToStr(Code) + '). See the Setup Log in your Windows TEMP folder. ' +
        'Security software may have blocked the installer helper.';
      SaveStringToFile(ErrorFile, UTF8Encode(ErrorText), False);
    end;
    Log(ErrorText);
  end;
end;

function LiveStartupEnabled(Root: String): Boolean;
var RunValue: String;
begin
  Result := RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'JiraOverlay', RunValue)
    and ((Pos(Lowercase(Root + '\jira_overlay.pyw'), Lowercase(RunValue)) > 0) or
         (Pos(Lowercase(Root + '\launch_installed.pyw'), Lowercase(RunValue)) > 0) or
         (Pos(Lowercase('"' + Root + '\JiraOverlay.exe"'), Lowercase(RunValue)) > 0));
end;

procedure InitializeWizard;
begin
  ExtractTemporaryFile('installer_helper.exe');
  Helper := ExpandConstant('{tmp}\installer_helper.exe');
  ErrorFile := ExpandConstant('{tmp}\jira-installer-result.txt');
  InstallRoot := WizardDirValue;
  AlreadyInstalled := FileExists(InstallRoot + '\unins000.exe');
  PreparationPage := CreateOutputProgressPage('Preparing installation', 'Checking apps and safely copying any selected personal data');
  LegacyPage := CreateInputDirPage(wpSelectTasks, 'Previous ZIP installation (optional)',
    'Fresh install or upgrade: the same installer handles both.',
    'If you used a ZIP/clone before, select its folder to COPY your settings and learner data. ' +
    'The old folder and its backups are kept. Leave blank for a new user. Setup will ask any running apps to quit automatically.', False, '');
  LegacyPage.Add('Previous application folder:');
  LegacyPage.Values[0] := ExpandConstant('{param:LEGACYDIR|}');
end;

procedure CurPageChanged(CurPageID: Integer);
var Root: String;
begin
  // One click: Inno always shows Ready to Install when no page came before it
  // (DisableReadyPage and ShouldSkipPage are ignored then), so press Install.
  // Posted, not called: Inno ignores the button while it is still changing page.
  // Only when setup is visible: a silent setup moves past Ready by itself,
  // and a click posted there arrives later and runs the install a second
  // time, the first time without preparing (closing the apps) at all.
  if CurPageID = wpReady then begin
    if not WizardSilent then PostMessage(WizardForm.NextButton.Handle, $00F5 {BM_CLICK}, 0, 0);
    exit;
  end;
  if CurPageID = wpSelectTasks then begin
    Root := WizardDirValue;
    // Task defaults are populated after InitializeWizard. Apply the live
    // preference only when this destination is first shown, preserving any
    // subsequent user selection when navigating Back/Next.
    if StartupSelectionRoot <> Root then begin
      StartupSelectionRoot := Root;
      if HasFlag('NOSTARTUP') then WizardSelectTasks('!startup')
      else if FileExists(Root + '\unins000.exe') then begin
        if LiveStartupEnabled(Root) then WizardSelectTasks('startup')
        else WizardSelectTasks('!startup');
      end;
    end;
  end;
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  InstallRoot := WizardDirValue;
  AlreadyInstalled := FileExists(InstallRoot + '\unins000.exe');
  // One click: tasks come only from /TASKS, a ZIP import only from /LEGACYDIR.
  Result := (PageID = wpSelectTasks) or (PageID = wpReady) or (PageID = LegacyPage.ID);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var Source, Detail: String;
begin
  Result := '';
#ifdef Native
  if not UpdateSourceValid(ExpandConstant('{param:UPDATESOURCE|}')) then begin
    Result := '[JIRA-I140] /UPDATESOURCE must be a UNC (\\server\share\folder) or drive (X:\folder) path. Nothing was changed.';
    exit;
  end;
#endif
  InstallRoot := WizardDirValue;
  AlreadyInstalled := FileExists(InstallRoot + '\unins000.exe');
  RequestedStartup := WizardIsTaskSelected('startup');
  // There is no task page: an upgrade keeps the live preference, snapshotted
  // BEFORE code/startup replacement (not Inno's saved selection from an older
  // installer); /TASKS=startup can only add it. /NOSTARTUP wins for all modes.
  if AlreadyInstalled then RequestedStartup := RequestedStartup or LiveStartupEnabled(InstallRoot);
  if HasFlag('NOSTARTUP') then RequestedStartup := False;
  Source := LegacyPage.Values[0];
  if HasFlag('NOMIGRATE') or AlreadyInstalled or HasExistingLearner(InstallRoot) then Source := '';
  PreparedSource := Source;
  // A silent setup skips every wizard page, so there is no page to show the
  // progress page over: showing it raised "List index out of bounds" (logged
  // and skipped, but an error all the same). Only a visible setup shows it.
  if not WizardSilent then begin
    PreparationPage.SetText('Checking the previous installation...', 'Running apps will be asked to quit automatically.');
    PreparationPage.SetProgress(0, 100);
    PreparationPage.Show;
    ShowingPreparation := True;
  end;
  try
#ifdef Native
    AppsStopped := True;
#endif
    if not RunHelper('Prepare', Source, Helper, False) then begin
      if not ReadResult(Detail) then Detail := 'Preparation failed. No application code was replaced.';
      Result := Detail;
    end;
  finally
    if ShowingPreparation then begin
      ShowingPreparation := False;
      PreparationPage.Hide;
    end;
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var Source, Detail: String;
begin
  if CurStep = ssPostInstall then begin
    Source := PreparedSource;
    if not RunHelper('Finish', Source, Helper, RequestedStartup) then begin
      if not ReadResult(Detail) then Detail := '[JIRA-I130] Startup registration failed.';
      RaiseException(Detail + ' Program files are installed. Run setup again to repair startup registration.');
    end;
#ifdef Native
    WriteUpdateSource;
#endif
  end;
#ifdef Native
  // ssDone comes only after a successful install.
  if CurStep = ssDone then RelaunchAfterUpdate;
#endif
end;

function InitializeUninstall: Boolean;
var Detail: String;
begin
  ErrorFile := ExpandConstant('{tmp}\jira-uninstall-result.txt');
  InstallRoot := ExpandConstant('{app}');
  Result := RunHelper('Stop', '', ExpandConstant('{app}\installer_helper.exe'), False);
  if not Result then begin
    if not ReadResult(Detail) then Detail := 'Close both Jira tray icons and retry uninstall.';
    MsgBox(Detail, mbError, MB_OK);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var Detail: String;
begin
  if CurUninstallStep = usUninstall then
    if not RunHelper('RemoveStartup', '', ExpandConstant('{app}\installer_helper.exe'), False) then begin
      if not ReadResult(Detail) then Detail := '[JIRA-I130] Cannot remove this installation startup entries.';
      RaiseException(Detail + ' Uninstall cancelled; personal data is retained.');
    end;
end;

// No broad uninstall deletion: Inno removes ONLY files it installed.
// Settings, credentials, models, history, reports and private backups remain.
