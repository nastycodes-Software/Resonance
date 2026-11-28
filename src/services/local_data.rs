use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// The URL used by the app when it asks the platform keychain to remember a login.
pub const SAVED_CREDENTIAL_URL: &str = "https://resonance.local/account";

/// GPUI stores Windows credentials under a `zed:url=` target name.
pub const SAVED_CREDENTIAL_TARGET: &str = "zed:url=https://resonance.local/account";

/// Categories of data that Resonance keeps on this device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LocalDataSelection {
    pub chat_history: bool,
    pub attachments: bool,
    pub credentials: bool,
}

impl LocalDataSelection {
    pub const fn all() -> Self {
        Self {
            chat_history: true,
            attachments: true,
            credentials: true,
        }
    }

    pub const fn none() -> Self {
        Self {
            chat_history: false,
            attachments: false,
            credentials: false,
        }
    }

    pub const fn is_empty(self) -> bool {
        !self.chat_history && !self.attachments && !self.credentials
    }

    pub const fn is_all(self) -> bool {
        self.chat_history && self.attachments && self.credentials
    }

    pub fn labels(self) -> Vec<&'static str> {
        let mut labels = Vec::new();
        if self.chat_history {
            labels.push("chat history");
        }
        if self.attachments {
            labels.push("cached attachments");
        }
        if self.credentials {
            labels.push("saved sign-in password");
        }
        labels
    }

    pub fn summary(self) -> String {
        let labels = self.labels();
        match labels.as_slice() {
            [] => "nothing".into(),
            [only] => (*only).into(),
            [first, second] => format!("{first} and {second}"),
            _ => {
                let (last, rest) = labels.split_last().expect("labels are not empty");
                format!("{}, and {last}", rest.join(", "))
            }
        }
    }
}

/// Returns the per-user directory that holds Resonance's local files.
pub fn data_root() -> Result<PathBuf, String> {
    let root = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("HOME"))
        .or_else(|| std::env::var_os("USERPROFILE"))
        .ok_or_else(|| {
            "Could not locate a per-user data directory for local messages.".to_string()
        })?;
    let root = PathBuf::from(root);
    if !root.is_absolute() {
        return Err("The per-user data directory must be an absolute path.".into());
    }
    Ok(root.join("Resonance"))
}

/// Returns the directory that holds encrypted chat history and cached attachments.
pub fn chats_directory() -> Result<PathBuf, String> {
    Ok(data_root()?.join("chats"))
}

/// Deletes the selected local data categories.
///
/// Selecting both chat history and attachments removes the whole Resonance data
/// directory, which also covers files written by future app versions.
pub fn delete_selected(selection: LocalDataSelection) -> Result<(), String> {
    if selection.is_empty() {
        return Ok(());
    }

    let mut errors = Vec::new();
    if selection.chat_history || selection.attachments {
        match data_root() {
            Ok(root) => {
                if let Err(error) = delete_selected_files(&root, selection) {
                    errors.push(error);
                }
            }
            Err(error) => errors.push(error),
        }
    }

    if selection.credentials
        && let Err(error) = delete_saved_credentials()
    {
        errors.push(error);
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(" "))
    }
}

fn delete_selected_files(root: &Path, selection: LocalDataSelection) -> Result<(), String> {
    if selection.chat_history && selection.attachments {
        return remove_dir_all_if_exists(root);
    }
    if !selection.chat_history && !selection.attachments {
        return Ok(());
    }

    let chats = root.join("chats");
    if selection.chat_history {
        delete_chat_history_in(&chats)?;
    }
    if selection.attachments {
        delete_attachments_in(&chats)?;
    }
    remove_dir_if_empty(&chats);
    remove_dir_if_empty(root);
    Ok(())
}

fn delete_chat_history_in(chats: &Path) -> Result<(), String> {
    let entries = match fs::read_dir(chats) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(format!(
                "Could not open the local chat directory {}: {error}",
                chats.display()
            ));
        }
    };

    let mut errors = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                errors.push(format!(
                    "Could not inspect the local chat directory {}: {error}",
                    chats.display()
                ));
                continue;
            }
        };
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                errors.push(format!(
                    "Could not inspect local chat data {}: {error}",
                    entry.path().display()
                ));
                continue;
            }
        };
        let is_attachment_directory = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.ends_with(".attachments"));
        if file_type.is_dir() && is_attachment_directory {
            continue;
        }
        if file_type.is_dir() {
            if let Err(error) = remove_dir_all_if_exists(&entry.path()) {
                errors.push(error);
            }
        } else {
            if let Err(error) = fs::remove_file(entry.path()) {
                errors.push(format!(
                    "Could not delete local chat data {}: {error}",
                    entry.path().display()
                ));
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(" "))
    }
}

fn delete_attachments_in(chats: &Path) -> Result<(), String> {
    let entries = match fs::read_dir(chats) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(format!(
                "Could not open the local chat directory {}: {error}",
                chats.display()
            ));
        }
    };

    let mut errors = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                errors.push(format!(
                    "Could not inspect the local chat directory {}: {error}",
                    chats.display()
                ));
                continue;
            }
        };
        let name = entry.file_name();
        let is_attachment_directory = name
            .to_str()
            .is_some_and(|name| name.ends_with(".attachments"));
        if !is_attachment_directory {
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(error) => {
                errors.push(format!(
                    "Could not inspect cached attachments {}: {error}",
                    entry.path().display()
                ));
                continue;
            }
        };
        if !file_type.is_dir() {
            continue;
        }
        if let Err(error) = remove_dir_all_if_exists(&entry.path()) {
            errors.push(error);
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(" "))
    }
}

fn remove_dir_all_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "Could not delete local app data {}: {error}",
            path.display()
        )),
    }
}

fn remove_dir_if_empty(path: &Path) {
    let Ok(mut entries) = fs::read_dir(path) else {
        return;
    };
    if entries.next().is_none() {
        let _ = fs::remove_dir(path);
    }
}

#[cfg(target_os = "windows")]
fn delete_saved_credentials() -> Result<(), String> {
    use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW};

    let target: Vec<u16> = SAVED_CREDENTIAL_TARGET
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let deleted = unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
    if deleted != 0 {
        return Ok(());
    }

    let error = std::io::Error::last_os_error();
    // ERROR_NOT_FOUND means the password was never saved on this device.
    if error.raw_os_error() == Some(1168) {
        return Ok(());
    }
    Err(format!(
        "Could not delete the saved sign-in password: {error}"
    ))
}

#[cfg(not(target_os = "windows"))]
fn delete_saved_credentials() -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_directory() -> PathBuf {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("the clock is after the Unix epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "resonance-local-data-test-{}-{suffix}",
            std::process::id()
        ))
    }

    #[test]
    fn chat_history_and_attachments_can_be_deleted_selectively() {
        let root = test_directory();
        let chats = root.join("chats");
        fs::create_dir_all(chats.join("account.attachments")).unwrap();
        fs::create_dir_all(chats.join("future-chat-data")).unwrap();
        fs::write(chats.join("account.json"), b"history").unwrap();
        fs::write(chats.join("account.bak"), b"backup").unwrap();
        fs::write(chats.join("account.tmp"), b"temporary").unwrap();
        fs::write(chats.join("future-chat-data").join("record"), b"history").unwrap();
        fs::write(
            chats.join("account.attachments").join("attachment"),
            b"ciphertext",
        )
        .unwrap();

        delete_selected_files(
            &root,
            LocalDataSelection {
                chat_history: true,
                attachments: false,
                credentials: false,
            },
        )
        .unwrap();
        assert!(!chats.join("account.json").exists());
        assert!(!chats.join("account.bak").exists());
        assert!(!chats.join("account.tmp").exists());
        assert!(!chats.join("future-chat-data").exists());
        assert!(chats.join("account.attachments").exists());

        delete_selected_files(
            &root,
            LocalDataSelection {
                chat_history: false,
                attachments: true,
                credentials: false,
            },
        )
        .unwrap();
        assert!(!chats.join("account.attachments").exists());
        assert!(!root.exists());

        if root.exists() {
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn selecting_all_file_categories_removes_unknown_app_data_too() {
        let root = test_directory();
        let chats = root.join("chats");
        fs::create_dir_all(chats.join("account.attachments")).unwrap();
        fs::create_dir_all(root.join("future-data")).unwrap();
        fs::write(chats.join("account.json"), b"history").unwrap();
        fs::write(
            chats.join("account.attachments").join("attachment"),
            b"ciphertext",
        )
        .unwrap();
        fs::write(root.join("future-data").join("record"), b"app data").unwrap();

        delete_selected_files(
            &root,
            LocalDataSelection {
                chat_history: true,
                attachments: true,
                credentials: false,
            },
        )
        .unwrap();

        assert!(!root.exists());
    }

    #[test]
    fn selection_labels_are_human_readable() {
        assert_eq!(LocalDataSelection::none().summary(), "nothing");
        assert_eq!(
            LocalDataSelection {
                chat_history: true,
                attachments: false,
                credentials: false,
            }
            .summary(),
            "chat history"
        );
        assert_eq!(
            LocalDataSelection {
                chat_history: true,
                attachments: true,
                credentials: true,
            }
            .summary(),
            "chat history, cached attachments, and saved sign-in password"
        );
        assert!(LocalDataSelection::all().is_all());
        assert!(LocalDataSelection::none().is_empty());
    }
}
