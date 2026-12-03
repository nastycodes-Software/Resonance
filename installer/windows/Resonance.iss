#define AppName "Resonance"
#define AppVersion "0.1.0"
#define AppPublisher "Resonance"
#define SourceRoot AddBackslash(SourcePath) + "..\..\"

[Setup]
AppId={{39B80C88-CF67-4A80-A029-B103C97F0B0B}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={localappdata}\Programs\Resonance
DefaultGroupName={#AppName}
UninstallDisplayIcon={app}\resonance.exe
PrivilegesRequired=lowest
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#SourceRoot}dist
OutputBaseFilename=Resonance-Setup-{#AppVersion}-x64
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
AppMutex=Local\Resonance.SingleInstance

[Files]
Source: "{#SourceRoot}target\release\resonance.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Resonance"; Filename: "{app}\resonance.exe"
Name: "{autodesktop}\Resonance"; Filename: "{app}\resonance.exe"; Tasks: desktopicon

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional shortcuts:"

[Code]
const
  CredentialTarget = 'zed:url=https://resonance.local/account';
  CRED_TYPE_GENERIC = 1;
  ERROR_NOT_FOUND = 1168;

var
  DeleteChatHistory: Boolean;
  DeleteAttachments: Boolean;
  DeleteSavedCredentials: Boolean;
  SelectAllCheck: TNewCheckBox;
  ChatHistoryCheck: TNewCheckBox;
  AttachmentsCheck: TNewCheckBox;
  CredentialsCheck: TNewCheckBox;
  PromptCompleted: Boolean;
  PromptAccepted: Boolean;
  DataDeletionCompleted: Boolean;

function CredDeleteW(TargetName: String; CredType: DWORD; Flags: DWORD): Integer;
  external 'CredDeleteW@advapi32.dll stdcall';

function DataRoot: String;
begin
  Result := ExpandConstant('{localappdata}\Resonance');
end;

function ChatsRoot: String;
begin
  Result := DataRoot + '\chats';
end;

procedure SelectAllClick(Sender: TObject);
begin
  ChatHistoryCheck.Checked := SelectAllCheck.Checked;
  AttachmentsCheck.Checked := SelectAllCheck.Checked;
  CredentialsCheck.Checked := SelectAllCheck.Checked;
end;

procedure CategoryClick(Sender: TObject);
begin
  SelectAllCheck.Checked := ChatHistoryCheck.Checked and
    AttachmentsCheck.Checked and CredentialsCheck.Checked;
end;

function DeleteChatHistoryFiles: Boolean;
var
  FindRec: TFindRec;
  Path: String;
  IsDirectory: Boolean;
begin
  Result := True;
  if not DirExists(ChatsRoot) then
    Exit;

  if FindFirst(ChatsRoot + '\*', FindRec) then begin
    try
      repeat
        if (FindRec.Name <> '.') and (FindRec.Name <> '..') then begin
          IsDirectory := (FindRec.Attributes and FILE_ATTRIBUTE_DIRECTORY) <> 0;
          if not (IsDirectory and
            (Pos('.attachments', FindRec.Name) =
              Length(FindRec.Name) - Length('.attachments') + 1)) then begin
            Path := ChatsRoot + '\' + FindRec.Name;
            if not DelTree(Path, IsDirectory, True, True) then
              Result := False;
          end;
        end;
      until not FindNext(FindRec);
    finally
      FindClose(FindRec);
    end;
  end;
end;

function DeleteAttachmentDirectories: Boolean;
var
  FindRec: TFindRec;
  Path: String;
begin
  Result := True;
  Path := ChatsRoot;
  if FindFirst(Path + '\*.attachments', FindRec) then begin
    try
      repeat
        if (FindRec.Attributes and FILE_ATTRIBUTE_DIRECTORY) <> 0 then begin
          if not DelTree(Path + '\' + FindRec.Name, True, True, True) then
            Result := False;
        end;
      until not FindNext(FindRec);
    finally
      FindClose(FindRec);
    end;
  end;
end;

function DeleteSavedPassword: Boolean;
begin
  Result := CredDeleteW(CredentialTarget, CRED_TYPE_GENERIC, 0) <> 0;
  if (not Result) and (DLLGetLastError = ERROR_NOT_FOUND) then
    Result := True;
end;

function DeleteSelectedData: Boolean;
begin
  if DataDeletionCompleted then begin
    Result := True;
    Exit;
  end;
  DataDeletionCompleted := True;
  Result := True;

  if DeleteChatHistory and DeleteAttachments then begin
    { Remove the whole app data directory so unknown/future app files go too. }
    if DirExists(DataRoot) then begin
      if not DelTree(DataRoot, True, True, True) then
        Result := False;
    end;
  end else begin
    if DeleteChatHistory then begin
      if not DeleteChatHistoryFiles then
        Result := False;
    end;
    if DeleteAttachments then begin
      if not DeleteAttachmentDirectories then
        Result := False;
    end;
    { DelTree with DeleteFiles=False removes the directory only when it is empty. }
    DelTree(ChatsRoot, True, False, False);
    DelTree(DataRoot, True, False, False);
  end;

  if DeleteSavedCredentials then begin
    if not DeleteSavedPassword then
      Result := False;
  end;
end;

function InitializeUninstall: Boolean;
var
  Form: TSetupForm;
  Intro: TNewStaticText;
  Note: TNewStaticText;
  UninstallButton: TNewButton;
  CancelButton: TNewButton;
begin
  if PromptCompleted then begin
    Result := PromptAccepted;
    Exit;
  end;

  if UninstallSilent then begin
    { Never delete personal data without an interactive choice. }
    PromptCompleted := True;
    PromptAccepted := True;
    DeleteChatHistory := False;
    DeleteAttachments := False;
    DeleteSavedCredentials := False;
    Result := True;
    Exit;
  end;

  Form := CreateCustomForm(480, 310, False, True);
  try
    Form.Caption := 'Uninstall Resonance';

    Intro := TNewStaticText.Create(Form);
    Intro.Parent := Form;
    Intro.Left := ScaleX(16);
    Intro.Top := ScaleY(16);
    Intro.Width := Form.ClientWidth - ScaleX(32);
    Intro.AutoSize := False;
    Intro.WordWrap := True;
    Intro.Caption := 'Choose which data Resonance should delete from this PC. ' +
      'Deleting data cannot be undone. Unchecked data stays on this PC.';
    Intro.AdjustHeight;

    SelectAllCheck := TNewCheckBox.Create(Form);
    SelectAllCheck.Parent := Form;
    SelectAllCheck.Left := ScaleX(16);
    SelectAllCheck.Top := ScaleY(68);
    SelectAllCheck.Width := Form.ClientWidth - ScaleX(32);
    SelectAllCheck.Caption := 'Select all local data';
    SelectAllCheck.Checked := True;
    SelectAllCheck.OnClick := @SelectAllClick;

    ChatHistoryCheck := TNewCheckBox.Create(Form);
    ChatHistoryCheck.Parent := Form;
    ChatHistoryCheck.Left := ScaleX(32);
    ChatHistoryCheck.Top := ScaleY(98);
    ChatHistoryCheck.Width := Form.ClientWidth - ScaleX(48);
    ChatHistoryCheck.Caption := 'Chat history (messages, conversations, contacts, device keys)';
    ChatHistoryCheck.Checked := True;
    ChatHistoryCheck.OnClick := @CategoryClick;

    AttachmentsCheck := TNewCheckBox.Create(Form);
    AttachmentsCheck.Parent := Form;
    AttachmentsCheck.Left := ScaleX(32);
    AttachmentsCheck.Top := ScaleY(126);
    AttachmentsCheck.Width := Form.ClientWidth - ScaleX(48);
    AttachmentsCheck.Caption := 'Cached attachments and voice notes';
    AttachmentsCheck.Checked := True;
    AttachmentsCheck.OnClick := @CategoryClick;

    CredentialsCheck := TNewCheckBox.Create(Form);
    CredentialsCheck.Parent := Form;
    CredentialsCheck.Left := ScaleX(32);
    CredentialsCheck.Top := ScaleY(154);
    CredentialsCheck.Width := Form.ClientWidth - ScaleX(48);
    CredentialsCheck.Caption := 'Saved sign-in password (Windows Credential Manager)';
    CredentialsCheck.Checked := True;
    CredentialsCheck.OnClick := @CategoryClick;

    Note := TNewStaticText.Create(Form);
    Note.Parent := Form;
    Note.Left := ScaleX(16);
    Note.Top := ScaleY(190);
    Note.Width := Form.ClientWidth - ScaleX(32);
    Note.AutoSize := False;
    Note.WordWrap := True;
    Note.Caption := 'Files you saved or downloaded outside the app are not affected.';
    Note.AdjustHeight;

    UninstallButton := TNewButton.Create(Form);
    UninstallButton.Parent := Form;
    UninstallButton.Caption := 'Uninstall';
    UninstallButton.ModalResult := mrOk;
    UninstallButton.Default := True;
    UninstallButton.Top := Form.ClientHeight - ScaleY(23 + 12);
    UninstallButton.Height := ScaleY(23);
    UninstallButton.Width := Form.CalculateButtonWidth([UninstallButton.Caption]);

    CancelButton := TNewButton.Create(Form);
    CancelButton.Parent := Form;
    CancelButton.Caption := 'Cancel';
    CancelButton.ModalResult := mrCancel;
    CancelButton.Cancel := True;
    CancelButton.Top := Form.ClientHeight - ScaleY(23 + 12);
    CancelButton.Height := ScaleY(23);
    CancelButton.Width := Form.CalculateButtonWidth([CancelButton.Caption]);

    UninstallButton.Left := Form.ClientWidth - ScaleX(12) - UninstallButton.Width -
      ScaleX(8) - CancelButton.Width;
    CancelButton.Left := Form.ClientWidth - ScaleX(12) - CancelButton.Width;

    Form.ActiveControl := SelectAllCheck;

    PromptAccepted := Form.ShowModal() = mrOk;
    PromptCompleted := True;
    Result := PromptAccepted;
    if not PromptAccepted then
      Exit;

    DeleteChatHistory := ChatHistoryCheck.Checked;
    DeleteAttachments := AttachmentsCheck.Checked;
    DeleteSavedCredentials := CredentialsCheck.Checked;
  finally
    Form.Free();
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usUninstall) and not DeleteSelectedData then
    MsgBox(
      'Resonance could not delete all selected local data. Some data may remain under ' +
      DataRoot + ' or in Windows Credential Manager. The uninstaller will continue.',
      mbError, MB_OK);
end;
