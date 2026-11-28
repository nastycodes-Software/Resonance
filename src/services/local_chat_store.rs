use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use zeroize::Zeroizing;

use crate::{
    models::{
        conversation::Conversation,
        message::{GroupRecipientDelivery, Message, RecipientDeliveryState},
        user::User,
    },
    services::relay::RelayEnvelope,
};

mod attachments;
mod data;
mod messages;
mod persistence;
mod synchronization;

#[cfg(test)]
use crate::services::relay::RelayDelivery;
use data::ChatData;
pub use data::{
    ContactIdentity, DeviceIdentity, HistoryAttachment, HistoryImportResult, HistorySnapshot,
    IdentityTrustStatus, MlsWelcomeRecord, PendingGroupMembershipChange, PendingInboundRelay,
};
pub(crate) use persistence::FILE_MAGIC;
use persistence::{decrypt_history, derive_storage_key, encrypt_history};

const MAX_ATTACHMENT_CIPHERTEXT_BYTES: usize = crate::services::attachment::MAX_ATTACHMENT_BYTES;
const MAX_ATTACHMENT_CHUNK_BYTES: usize = 256 * 1024;

fn timestamp_sort_key(timestamp: &str) -> Option<i64> {
    if let Ok(numeric) = timestamp.parse::<i64>() {
        let seconds = if numeric.abs() >= 100_000_000_000 {
            numeric.div_euclid(1000)
        } else {
            numeric
        };
        if let Some(datetime) = chrono::DateTime::<chrono::Utc>::from_timestamp(seconds, 0) {
            return Some(datetime.timestamp());
        }
    }
    chrono::DateTime::parse_from_rfc3339(timestamp)
        .ok()
        .map(|datetime| datetime.timestamp())
}

fn sort_conversations_newest_first(conversations: &mut [Conversation]) {
    conversations.sort_by(|left, right| {
        let left_key = timestamp_sort_key(&left.updated_at);
        let right_key = timestamp_sort_key(&right.updated_at);
        right_key
            .unwrap_or(i64::MIN)
            .cmp(&left_key.unwrap_or(i64::MIN))
            .then_with(|| left.id.cmp(&right.id))
    });
}

fn refresh_group_message_state(message: &mut Message) {
    if message
        .group_deliveries
        .iter()
        .all(|recipient| recipient.state == RecipientDeliveryState::Delivered)
    {
        message.delivery_state = "delivered".into();
    } else if message
        .group_deliveries
        .iter()
        .any(|recipient| recipient.state == RecipientDeliveryState::Pending)
    {
        message.delivery_state = "relayed".into();
    } else {
        message.delivery_state = "failed".into();
    }

    if message
        .group_deliveries
        .iter()
        .all(|recipient| recipient.delivered_at.is_some())
    {
        message.delivered_at = message
            .group_deliveries
            .iter()
            .filter_map(|recipient| recipient.delivered_at.as_ref())
            .max()
            .cloned();
    }
    if message
        .group_deliveries
        .iter()
        .all(|recipient| recipient.read_at.is_some())
    {
        message.read_at = message
            .group_deliveries
            .iter()
            .filter_map(|recipient| recipient.read_at.as_ref())
            .max()
            .cloned();
    }
}

#[derive(Clone)]
pub struct LocalChatStore {
    path: Option<PathBuf>,
    data: Arc<Mutex<ChatData>>,
    account_id: Option<String>,
    encryption_key: Option<Arc<Zeroizing<[u8; 32]>>>,
    attachment_serving_progress: Arc<Mutex<HashMap<(String, String), AttachmentServingProgress>>>,
    write_lock: Arc<Mutex<()>>,
    mls_bootstrap_lock: Arc<Mutex<()>>,
    deleted: Arc<AtomicBool>,
}

struct AttachmentServingProgress {
    ranges: Vec<(u64, u64)>,
    total_size: u64,
    started: Instant,
}

impl LocalChatStore {
    pub fn open(account_id: &str, identity_key: &[u8]) -> Result<Self, String> {
        let directory = crate::services::local_data::chats_directory()?;
        Self::load(
            directory.join(format!("{account_id}.json")),
            account_id,
            identity_key,
        )
    }

    #[cfg(test)]
    pub(crate) fn open_at(path: PathBuf, identity_key: &[u8]) -> Result<Self, String> {
        Self::load(path, "test-account", identity_key)
    }

    fn load(path: PathBuf, account_id: &str, identity_key: &[u8]) -> Result<Self, String> {
        let directory = path
            .parent()
            .ok_or_else(|| "The local chat path has no parent directory.".to_string())?;
        fs::create_dir_all(directory)
            .map_err(|error| format!("Could not create the local chat directory: {error}"))?;
        let backup = path.with_extension("bak");
        if !path.exists() && backup.exists() {
            fs::rename(&backup, &path)
                .map_err(|error| format!("Could not restore local chat history: {error}"))?;
        }
        let encryption_key = Arc::new(derive_storage_key(identity_key)?);
        let (data, migrate_legacy) = if path.exists() {
            let bytes = fs::read(&path)
                .map_err(|error| format!("Could not read local chat history: {error}"))?;
            if bytes.starts_with(FILE_MAGIC) {
                let plaintext = decrypt_history(&bytes, account_id, &encryption_key)?;
                let mut data: ChatData = serde_json::from_slice(&plaintext)
                    .map_err(|error| format!("Local chat history is invalid: {error}"))?;
                let normalized = data.normalize_messages();
                (data, normalized)
            } else {
                let mut data: ChatData = serde_json::from_slice(&bytes)
                    .map_err(|error| format!("Local chat history is invalid: {error}"))?;
                data.normalize_messages();
                (data, true)
            }
        } else {
            (ChatData::default(), false)
        };
        let store = Self {
            path: Some(path),
            data: Arc::new(Mutex::new(data)),
            account_id: Some(account_id.to_string()),
            encryption_key: Some(encryption_key),
            attachment_serving_progress: Arc::new(Mutex::new(HashMap::new())),
            write_lock: Arc::new(Mutex::new(())),
            mls_bootstrap_lock: Arc::new(Mutex::new(())),
            deleted: Arc::new(AtomicBool::new(false)),
        };
        if migrate_legacy {
            let data = store
                .data
                .lock()
                .map_err(|_| "Local chat history is unavailable.".to_string())?;
            store.persist(&data)?;
        } else if backup.exists() {
            fs::remove_file(&backup)
                .map_err(|error| format!("Could not remove the recovered chat backup: {error}"))?;
        }
        Ok(store)
    }

    #[cfg(test)]
    pub(crate) fn in_memory() -> Self {
        Self {
            path: None,
            data: Arc::new(Mutex::new(ChatData::default())),
            account_id: None,
            encryption_key: None,
            attachment_serving_progress: Arc::new(Mutex::new(HashMap::new())),
            write_lock: Arc::new(Mutex::new(())),
            mls_bootstrap_lock: Arc::new(Mutex::new(())),
            deleted: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn lock_mls_bootstrap(&self) -> Result<MutexGuard<'_, ()>, String> {
        self.mls_bootstrap_lock
            .lock()
            .map_err(|_| "MLS conversation setup is unavailable.".to_string())
    }

    /// Prevents this store and any clones from writing data after a purge.
    pub fn mark_data_deleted(&self) {
        self.deleted.store(true, Ordering::SeqCst);
        {
            let _write_guard = self
                .write_lock
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        if let Ok(mut data) = self.data.lock() {
            *data = ChatData::default();
        }
        if let Ok(mut progress) = self.attachment_serving_progress.lock() {
            progress.clear();
        }
    }

    fn ensure_not_deleted(&self) -> Result<(), String> {
        if self.deleted.load(Ordering::SeqCst) {
            Err("Local chat data has been deleted.".into())
        } else {
            Ok(())
        }
    }

    pub fn conversations(&self) -> Result<Vec<Conversation>, String> {
        self.data
            .lock()
            .map(|data| {
                let mut conversations = data.conversations.clone();
                sort_conversations_newest_first(&mut conversations);
                conversations
            })
            .map_err(|_| "Local chat history is unavailable.".into())
    }

    pub fn messages(&self) -> Result<Vec<Message>, String> {
        self.data
            .lock()
            .map(|data| data.messages.clone())
            .map_err(|_| "Local chat history is unavailable.".into())
    }

    pub fn get_message(&self, message_id: &str) -> Result<Message, String> {
        self.data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?
            .message(message_id)
            .cloned()
            .ok_or_else(|| "The local message could not be found.".to_string())
    }

    pub fn set_message_queue_sequence(
        &self,
        message_id: &str,
        queue_sequence: u64,
    ) -> Result<(), String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let Some(message) = data.message_mut(message_id) else {
            return Err("The local message could not be found.".to_string());
        };
        if message.queue_sequence == Some(queue_sequence) {
            return Ok(());
        }
        message.queue_sequence = Some(queue_sequence);
        self.persist(&data)
    }

    fn persist(&self, data: &ChatData) -> Result<(), String> {
        let _write_guard = self
            .write_lock
            .lock()
            .map_err(|_| "Local chat storage is unavailable.".to_string())?;
        self.ensure_not_deleted()?;
        let Some(path) = self.path.as_ref() else {
            return Ok(());
        };
        let plaintext = serde_json::to_vec(data)
            .map_err(|error| format!("Could not encode local chat history: {error}"))?;
        let account_id = self
            .account_id
            .as_deref()
            .ok_or_else(|| "The local chat account is unavailable.".to_string())?;
        let encryption_key = self
            .encryption_key
            .as_deref()
            .ok_or_else(|| "The local chat encryption key is unavailable.".to_string())?;
        let bytes = encrypt_history(&plaintext, account_id, encryption_key)?;
        let suffix = new_id()?;
        let temporary = path.with_extension(format!("{suffix}.tmp"));
        let backup = path.with_extension("bak");
        fs::write(&temporary, bytes)
            .map_err(|error| format!("Could not write local chat history: {error}"))?;
        if path.exists() {
            if backup.exists() {
                fs::remove_file(&backup)
                    .map_err(|error| format!("Could not replace the local chat backup: {error}"))?;
            }
            fs::rename(path, &backup)
                .map_err(|error| format!("Could not back up local chat history: {error}"))?;
        }
        if let Err(error) = fs::rename(&temporary, path) {
            if backup.exists() {
                match fs::rename(&backup, path) {
                    Ok(()) => {}
                    Err(restore_error) => {
                        let _ = fs::remove_file(&temporary);
                        return Err(format!(
                            "Could not save local chat history ({error}) or restore its backup ({restore_error})."
                        ));
                    }
                }
            }
            let _ = fs::remove_file(&temporary);
            return Err(format!("Could not save local chat history: {error}"));
        }
        if backup.exists() {
            fs::remove_file(&backup)
                .map_err(|error| format!("Could not remove the local chat backup: {error}"))?;
        }
        Ok(())
    }
}

fn valid_group_id(group_id: &str) -> bool {
    group_id.len() == 32 && group_id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_identity_public_key(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn valid_group_members(members: &[User]) -> bool {
    if !(3..=12).contains(&members.len()) {
        return false;
    }
    let mut ids = std::collections::HashSet::new();
    members.iter().all(|member| {
        member.id.len() == 64
            && member.id.bytes().all(|byte| byte.is_ascii_hexdigit())
            && !member.name.trim().is_empty()
            && member.name.chars().count() <= 64
            && member.username.len() <= 32
            && ids.insert(member.id.as_str())
    })
}

fn same_member_ids(members: &[User], member_ids: &[String]) -> bool {
    let expected = members
        .iter()
        .map(|member| member.id.as_str())
        .collect::<std::collections::HashSet<_>>();
    let actual = member_ids
        .iter()
        .map(String::as_str)
        .collect::<std::collections::HashSet<_>>();
    expected.len() == members.len() && actual.len() == member_ids.len() && expected == actual
}

pub fn timestamp() -> Result<String, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs().to_string())
        .map_err(|_| "The device clock is before the Unix epoch.".into())
}

pub fn new_id() -> Result<String, String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| "Could not create a local conversation identifier.".to_string())?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests;
