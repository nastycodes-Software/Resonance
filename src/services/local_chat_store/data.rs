use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::{
    models::{
        conversation::Conversation,
        message::Message,
        user::User,
    },
    services::relay::{RelayDelivery, RelayEnvelope},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdentityTrustStatus {
    Unverified,
    Verified,
    Changed,
    Revoked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactIdentity {
    pub observed_public_key: String,
    pub trusted_public_key: Option<String>,
    pub status: IdentityTrustStatus,
    #[serde(default)]
    pub previous_public_keys: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MlsWelcomeRecord {
    pub welcome: String,
    pub message_id: String,
    pub sent_at: String,
    pub queued_recipients: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PendingGroupMembershipChange {
    pub group_id: String,
    pub operation_id: String,
    pub expected_version: u64,
    pub members: Vec<User>,
    pub deliveries: Vec<RelayDelivery>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingInboundRelay {
    pub sender_public_key: String,
    pub envelope: RelayEnvelope,
    #[serde(default)]
    pub lease_token: Option<String>,
    #[serde(default)]
    pub queue_sequence: Option<u64>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceIdentity {
    pub id: String,
    pub secret: String,
    #[serde(default)]
    pub signing_private_key: String,
    #[serde(default)]
    pub encryption_private_key: String,
    #[serde(default)]
    pub enrollment_request_id: String,
    #[serde(default)]
    pub enrollment_nonce: String,
    #[serde(default = "default_device_name")]
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryAttachment {
    pub attachment_id: String,
    pub ciphertext: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistorySnapshot {
    pub version: u8,
    pub account_public_key: String,
    pub source_device_id: String,
    pub target_device_id: String,
    pub conversations: Vec<Conversation>,
    pub messages: Vec<Message>,
    pub mls_storage: Vec<u8>,
    pub attachments: Vec<HistoryAttachment>,
    pub unavailable_attachment_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryImportResult {
    pub imported_conversations: usize,
    pub imported_messages: usize,
    pub imported_attachments: usize,
    pub unavailable_attachment_ids: Vec<String>,
}

pub(crate) fn default_device_name() -> String {
    "Resonance desktop".into()
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct ChatData {
    pub(crate) conversations: Vec<Conversation>,
    pub(crate) messages: Vec<Message>,
    #[serde(skip)]
    message_index: HashMap<String, usize>,
    #[serde(default)]
    pub(crate) mls_storage: Vec<u8>,
    #[serde(default)]
    pub(crate) mls_welcomes: HashMap<String, MlsWelcomeRecord>,
    #[serde(default)]
    pub(crate) pending_group_changes: HashMap<String, PendingGroupMembershipChange>,
    #[serde(default)]
    pub(crate) pending_group_commit_deliveries: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub(crate) known_friend_ids: Vec<String>,
    #[serde(default)]
    pub(crate) friend_list_initialized: bool,
    #[serde(default)]
    pub(crate) contact_identities: HashMap<String, ContactIdentity>,
    #[serde(default)]
    pub(crate) mls_credential_changes: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub(crate) attachment_transfer_receipts: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub(crate) pending_inbound_relays: HashMap<String, PendingInboundRelay>,
    #[serde(default)]
    pub(crate) device_identity: Option<DeviceIdentity>,
}

impl ChatData {
    pub(crate) fn rebuild_message_index(&mut self) {
        self.message_index.clear();
        for (index, message) in self.messages.iter().enumerate() {
            if message.id.is_empty() {
                continue;
            }
            self.message_index.entry(message.id.clone()).or_insert(index);
        }
    }

    pub(crate) fn normalize_messages(&mut self) -> bool {
        let original_len = self.messages.len();
        let mut unique = Vec::<Message>::with_capacity(self.messages.len());
        let mut positions = HashMap::<String, usize>::with_capacity(self.messages.len());
        let mut changed = false;
        for message in self.messages.drain(..) {
            if message.id.is_empty() {
                changed = true;
                continue;
            }
            if let Some(index) = positions.get(&message.id).copied() {
                changed |= merge_duplicate_message(&mut unique[index], &message);
                continue;
            }
            positions.insert(message.id.clone(), unique.len());
            unique.push(message);
        }
        if unique.len() != original_len {
            changed = true;
        }
        self.messages = unique;
        self.rebuild_message_index();
        changed
    }

    pub(crate) fn upsert_message(&mut self, message: Message) -> bool {
        if message.id.is_empty() {
            return false;
        }
        if let Some(&index) = self.message_index.get(&message.id)
            && let Some(existing) = self.messages.get_mut(index)
        {
            return merge_duplicate_message(existing, &message);
        }
        let index = self.messages.len();
        self.messages.push(message);
        self.message_index.insert(
            self.messages
                .last()
                .map(|saved| saved.id.clone())
                .unwrap_or_default(),
            index,
        );
        true
    }

    pub(crate) fn message_mut(&mut self, message_id: &str) -> Option<&mut Message> {
        let index = self.message_index.get(message_id).copied()?;
        self.messages.get_mut(index)
    }

    pub(crate) fn message(&self, message_id: &str) -> Option<&Message> {
        let index = self.message_index.get(message_id).copied()?;
        self.messages.get(index)
    }
}

fn merge_duplicate_message(existing: &mut Message, incoming: &Message) -> bool {
    let mut changed = false;
    if existing.queue_sequence.is_none() && incoming.queue_sequence.is_some() {
        existing.queue_sequence = incoming.queue_sequence;
        changed = true;
    }
    if existing.delivery_state == "not_delivered"
        && incoming.delivery_state != "not_delivered"
        && !existing.deleted
    {
        existing.delivery_state = incoming.delivery_state.clone();
        changed = true;
    }
    if existing.last_queued_at.is_none() && incoming.last_queued_at.is_some() {
        existing.last_queued_at = incoming.last_queued_at.clone();
        changed = true;
    }
    if existing.delivered_at.is_none() && incoming.delivered_at.is_some() {
        existing.delivered_at = incoming.delivered_at.clone();
        changed = true;
    }
    if existing.read_at.is_none() && incoming.read_at.is_some() {
        existing.read_at = incoming.read_at.clone();
        changed = true;
    }
    if !existing.deleted && incoming.deleted {
        existing.deleted = true;
        existing.body.clear();
        existing.attachment = None;
        existing.attachments.clear();
        changed = true;
    }
    changed
}
