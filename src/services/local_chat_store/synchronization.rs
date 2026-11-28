use super::*;

impl super::LocalChatStore {
    pub fn save_pending_inbound_relay(
        &self,
        sender_public_key: &str,
        envelope: &RelayEnvelope,
        lease_token: Option<&str>,
        queue_sequence: Option<u64>,
    ) -> Result<(), String> {
        if envelope.message_id.len() != 32
            || !envelope
                .message_id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            || sender_public_key != envelope.sender_id
        {
            return Err("The pending inbound relay is invalid.".into());
        }
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        if let Some(existing) = data.pending_inbound_relays.get_mut(&envelope.message_id) {
            if existing.sender_public_key != sender_public_key || existing.envelope != *envelope {
                return Err("The pending message identifier conflicts with another relay.".into());
            }
            if let Some(lease_token) = lease_token {
                if existing.lease_token.as_deref() != Some(lease_token) {
                    existing.lease_token = Some(lease_token.to_string());
                    self.persist(&data)?;
                }
            }
            return Ok(());
        }
        if data.pending_inbound_relays.len() >= 10_000 {
            return Err("The encrypted inbound message quarantine is full.".into());
        }
        data.pending_inbound_relays.insert(
            envelope.message_id.clone(),
            PendingInboundRelay {
                sender_public_key: sender_public_key.to_string(),
                envelope: envelope.clone(),
                lease_token: lease_token.map(str::to_string),
                queue_sequence,
            },
        );
        self.persist(&data)
    }

    pub fn device_identity(&self) -> Result<DeviceIdentity, String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let mut identity = data.device_identity.clone().unwrap_or(DeviceIdentity {
            id: new_id()?,
            secret: format!("{}{}", new_id()?, new_id()?),
            signing_private_key: String::new(),
            encryption_private_key: String::new(),
            enrollment_request_id: String::new(),
            enrollment_nonce: String::new(),
            name: data::default_device_name(),
        });
        if identity.signing_private_key.is_empty() || identity.encryption_private_key.is_empty() {
            let (signing_key, encryption_key) =
                crate::services::device_enrollment::generate_device_keys()?;
            identity.signing_private_key = signing_key;
            identity.encryption_private_key = encryption_key;
        }
        if identity.enrollment_request_id.is_empty() {
            identity.enrollment_request_id = new_id()?;
        }
        if identity.enrollment_nonce.is_empty() {
            identity.enrollment_nonce = format!("{}{}", new_id()?, new_id()?);
        }
        if identity.name.is_empty() {
            identity.name = data::default_device_name();
        }
        data.device_identity = Some(identity.clone());
        self.persist(&data)?;
        Ok(identity)
    }

    pub fn rename_local_device(&self, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
            return Err("The device name must contain 1–80 non-control characters.".into());
        }
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let identity = data
            .device_identity
            .as_mut()
            .ok_or_else(|| "The local device identity is unavailable.".to_string())?;
        identity.name = name.to_string();
        self.persist(&data)
    }

    pub fn restart_device_enrollment(&self) -> Result<DeviceIdentity, String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let identity = data
            .device_identity
            .as_mut()
            .ok_or_else(|| "The local device identity is unavailable.".to_string())?;
        identity.enrollment_request_id = new_id()?;
        identity.enrollment_nonce = format!("{}{}", new_id()?, new_id()?);
        let identity = identity.clone();
        self.persist(&data)?;
        Ok(identity)
    }

    pub fn export_history_snapshot(
        &self,
        account_public_key: &str,
        source_device_id: &str,
        target_device_id: &str,
    ) -> Result<HistorySnapshot, String> {
        let (conversations, messages, mls_storage) = {
            let data = self
                .data
                .lock()
                .map_err(|_| "Local chat history is unavailable.".to_string())?;
            (
                data.conversations.clone(),
                data.messages.clone(),
                data.mls_storage.clone(),
            )
        };
        let attachment_ids = messages
            .iter()
            .flat_map(Message::attachments)
            .map(|attachment| attachment.attachment_id.clone())
            .collect::<HashSet<_>>();
        let mut attachments = Vec::new();
        let mut unavailable_attachment_ids = Vec::new();
        for attachment_id in attachment_ids {
            if self.has_attachment_ciphertext(&attachment_id)? {
                attachments.push(HistoryAttachment {
                    attachment_id: attachment_id.clone(),
                    ciphertext: self.read_attachment_ciphertext(&attachment_id)?,
                });
            } else {
                unavailable_attachment_ids.push(attachment_id);
            }
        }
        Ok(HistorySnapshot {
            version: 1,
            account_public_key: account_public_key.to_ascii_lowercase(),
            source_device_id: source_device_id.to_ascii_lowercase(),
            target_device_id: target_device_id.to_ascii_lowercase(),
            conversations,
            messages,
            mls_storage,
            attachments,
            unavailable_attachment_ids,
        })
    }

    pub fn import_history_snapshot(
        &self,
        snapshot: HistorySnapshot,
        account_public_key: &str,
        target_device_id: &str,
    ) -> Result<HistoryImportResult, String> {
        if snapshot.version != 1
            || snapshot.account_public_key != account_public_key.to_ascii_lowercase()
            || snapshot.target_device_id != target_device_id.to_ascii_lowercase()
        {
            return Err("The history snapshot belongs to another account or device.".into());
        }
        let conversation_ids = snapshot
            .conversations
            .iter()
            .map(|conversation| conversation.id.as_str())
            .collect::<HashSet<_>>();
        if conversation_ids.len() != snapshot.conversations.len()
            || snapshot
                .messages
                .iter()
                .any(|message| !conversation_ids.contains(message.conversation_id.as_str()))
        {
            return Err("The history snapshot contains invalid conversation references.".into());
        }
        let mut attachment_ids = HashSet::new();
        for attachment in &snapshot.attachments {
            if !crate::services::attachment::valid_id(&attachment.attachment_id)
                || !attachment_ids.insert(attachment.attachment_id.as_str())
            {
                return Err("The history snapshot contains invalid attachment references.".into());
            }
            if attachment.ciphertext.len() < 16
                || attachment.ciphertext.len() > MAX_ATTACHMENT_CIPHERTEXT_BYTES
            {
                return Err("A synchronized attachment has an invalid ciphertext size.".into());
            }
        }
        if snapshot.mls_storage.len() > crate::services::mls::MAX_STORED_MLS_BYTES {
            return Err("The synchronized MLS state exceeds the local storage limit.".into());
        }

        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        if !data.mls_storage.is_empty()
            && !snapshot.mls_storage.is_empty()
            && data.mls_storage != snapshot.mls_storage
        {
            return Err(
                "Local MLS groups already exist; history cannot safely replace their state.".into(),
            );
        }
        for conversation in &snapshot.conversations {
            if let Some(existing) = data
                .conversations
                .iter()
                .find(|existing| existing.id == conversation.id)
                && (existing.user_id != conversation.user_id
                    || existing.is_group() != conversation.is_group())
            {
                return Err(
                    "A synchronized conversation conflicts with local conversation identity."
                        .into(),
                );
            }
        }
        for message in &snapshot.messages {
            if let Some(existing) = data
                .messages
                .iter()
                .find(|existing| existing.id == message.id)
                && (existing.conversation_id != message.conversation_id
                    || existing.author_id != message.author_id
                    || existing.body != message.body
                    || existing.sent_at != message.sent_at
                    || existing.attachments != message.attachments
                    || existing.attachment != message.attachment)
            {
                return Err("A synchronized message conflicts with local message identity.".into());
            }
        }
        let mut imported_attachments = 0;
        for attachment in &snapshot.attachments {
            if self.has_attachment_ciphertext(&attachment.attachment_id)? {
                if self.read_attachment_ciphertext(&attachment.attachment_id)?
                    != attachment.ciphertext
                {
                    return Err("A synchronized attachment conflicts with local ciphertext.".into());
                }
            } else {
                self.save_attachment_ciphertext(&attachment.attachment_id, &attachment.ciphertext)?;
                imported_attachments += 1;
            }
        }
        let mut imported_conversations = 0;
        for conversation in snapshot.conversations {
            if !data
                .conversations
                .iter()
                .any(|existing| existing.id == conversation.id)
            {
                data.conversations.push(conversation);
                imported_conversations += 1;
            }
        }
        let mut imported_messages = 0;
        for message in snapshot.messages {
            if data.upsert_message(message) {
                imported_messages += 1;
            }
        }
        if data.mls_storage.is_empty() {
            data.mls_storage = snapshot.mls_storage;
        }
        self.persist(&data)?;
        Ok(HistoryImportResult {
            imported_conversations,
            imported_messages,
            imported_attachments,
            unavailable_attachment_ids: snapshot.unavailable_attachment_ids,
        })
    }

    pub fn pending_inbound_relays(&self) -> Result<Vec<PendingInboundRelay>, String> {
        let mut pending = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?
            .pending_inbound_relays
            .values()
            .cloned()
            .collect::<Vec<_>>();
        pending.sort_by(|left, right| {
            left.envelope
                .sent_at
                .cmp(&right.envelope.sent_at)
                .then_with(|| left.envelope.message_id.cmp(&right.envelope.message_id))
        });
        Ok(pending)
    }

    pub fn remove_pending_inbound_relay(&self, message_id: &str) -> Result<(), String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        if data.pending_inbound_relays.remove(message_id).is_some() {
            self.persist(&data)?;
        }
        Ok(())
    }

    pub(crate) fn mls_storage_snapshot(&self) -> Result<Vec<u8>, String> {
        self.data
            .lock()
            .map(|data| data.mls_storage.clone())
            .map_err(|_| "Local chat history is unavailable.".into())
    }

    pub(crate) fn save_mls_storage_snapshot(&self, snapshot: Vec<u8>) -> Result<(), String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        data.mls_storage = snapshot;
        self.persist(&data)
    }

    pub fn save_mls_welcome(
        &self,
        conversation_id: &str,
        welcome: &str,
    ) -> Result<MlsWelcomeRecord, String> {
        if conversation_id.len() != 32
            || !conversation_id.bytes().all(|byte| byte.is_ascii_hexdigit())
            || welcome.is_empty()
            || welcome.len() > 30_000
            || !welcome.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("The MLS Welcome record is invalid.".into());
        }
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        if let Some(record) = data.mls_welcomes.get(conversation_id) {
            if record.welcome != welcome {
                return Err("The conversation already has a different MLS Welcome.".into());
            }
            return Ok(record.clone());
        }
        let record = MlsWelcomeRecord {
            welcome: welcome.to_string(),
            message_id: new_id()?,
            sent_at: timestamp()?,
            queued_recipients: Vec::new(),
        };
        data.mls_welcomes
            .insert(conversation_id.to_string(), record.clone());
        self.persist(&data)?;
        Ok(record)
    }

    pub fn mls_welcome(&self, conversation_id: &str) -> Result<Option<MlsWelcomeRecord>, String> {
        self.data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())
            .map(|data| data.mls_welcomes.get(conversation_id).cloned())
    }

    pub fn mark_mls_welcome_queued(
        &self,
        conversation_id: &str,
        recipient_id: &str,
    ) -> Result<(), String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let record = data
            .mls_welcomes
            .get_mut(conversation_id)
            .ok_or_else(|| "The MLS Welcome record is unavailable.".to_string())?;
        if !record
            .queued_recipients
            .iter()
            .any(|recipient| recipient == recipient_id)
        {
            record.queued_recipients.push(recipient_id.to_string());
            self.persist(&data)?;
        }
        Ok(())
    }

    pub fn pending_group_change(
        &self,
        group_id: &str,
    ) -> Result<Option<PendingGroupMembershipChange>, String> {
        self.data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())
            .map(|data| data.pending_group_changes.get(group_id).cloned())
    }

    pub fn pending_group_changes(&self) -> Result<Vec<PendingGroupMembershipChange>, String> {
        self.data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())
            .map(|data| data.pending_group_changes.values().cloned().collect())
    }

    pub fn group_commit_delivery_pending(&self, group_id: &str) -> Result<bool, String> {
        self.data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())
            .map(|data| {
                data.pending_group_commit_deliveries
                    .get(group_id)
                    .is_some_and(|message_ids| !message_ids.is_empty())
            })
    }

    pub fn acknowledge_group_commit_deliveries(
        &self,
        delivered_message_ids: &[String],
    ) -> Result<(), String> {
        if delivered_message_ids.is_empty() {
            return Ok(());
        }
        let delivered = delivered_message_ids
            .iter()
            .map(String::as_str)
            .collect::<std::collections::HashSet<_>>();
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let mut changed = false;
        data.pending_group_commit_deliveries
            .retain(|_, message_ids| {
                let original_len = message_ids.len();
                message_ids.retain(|message_id| !delivered.contains(message_id.as_str()));
                changed |= original_len != message_ids.len();
                !message_ids.is_empty()
            });
        if changed {
            self.persist(&data)?;
        }
        Ok(())
    }

    pub fn save_pending_group_change(
        &self,
        change: PendingGroupMembershipChange,
        mls_snapshot: Vec<u8>,
    ) -> Result<(), String> {
        if !valid_group_id(&change.group_id)
            || !valid_group_id(&change.operation_id)
            || change.expected_version == u64::MAX
            || !(3..=12).contains(&change.members.len())
            || change.deliveries.len() < 2
            || change.deliveries.len() > 12
            || !valid_group_members(&change.members)
        {
            return Err("The pending group membership change is invalid.".into());
        }
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        if let Some(existing) = data.pending_group_changes.get(&change.group_id) {
            if existing == &change {
                return Ok(());
            }
            return Err("The group already has another pending membership change.".into());
        }
        let conversation = data
            .conversations
            .iter()
            .find(|conversation| conversation.id == change.group_id && conversation.is_group())
            .ok_or_else(|| "The local group conversation is unavailable.".to_string())?;
        if conversation.membership_version != change.expected_version
            || conversation
                .members
                .first()
                .map(|member| member.id.as_str())
                != change.members.first().map(|member| member.id.as_str())
        {
            return Err("The local group roster changed before the operation was saved.".into());
        }
        data.mls_storage = mls_snapshot;
        data.pending_group_changes
            .insert(change.group_id.clone(), change);
        self.persist(&data)
    }

    pub fn complete_pending_group_change(
        &self,
        group_id: &str,
        operation_id: &str,
        membership_version: u64,
        actual_member_ids: &[String],
        mls_snapshot: Vec<u8>,
    ) -> Result<(), String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let pending = data
            .pending_group_changes
            .get(group_id)
            .ok_or_else(|| "The pending group membership change is unavailable.".to_string())?;
        let expected_version = pending.expected_version;
        let expected_operation_id = pending.operation_id.clone();
        let expected_members = pending.members.clone();
        let current_member_ids = expected_members
            .iter()
            .map(|member| member.id.as_str())
            .collect::<std::collections::HashSet<_>>();
        let delivery_ids = pending
            .deliveries
            .iter()
            .filter(|delivery| current_member_ids.contains(delivery.recipient_public_key.as_str()))
            .map(|delivery| delivery.envelope.message_id.clone())
            .collect::<Vec<_>>();
        if expected_operation_id != operation_id
            || membership_version != expected_version + 1
            || !same_member_ids(&expected_members, actual_member_ids)
        {
            return Err("The committed MLS group does not match the pending roster change.".into());
        }
        let conversation = data
            .conversations
            .iter_mut()
            .find(|conversation| conversation.id == group_id && conversation.is_group())
            .ok_or_else(|| "The local group conversation is unavailable.".to_string())?;
        if conversation.membership_version != expected_version {
            return Err("The local group version changed before the commit completed.".into());
        }
        conversation.members = expected_members;
        conversation.membership_version = membership_version;
        data.mls_storage = mls_snapshot;
        data.pending_group_changes.remove(group_id);
        if !delivery_ids.is_empty() {
            data.pending_group_commit_deliveries
                .insert(group_id.to_string(), delivery_ids);
        }
        self.persist(&data)
    }

    pub fn apply_remote_group_change(
        &self,
        group_id: &str,
        membership_version: u64,
        members: Vec<User>,
        actual_member_ids: &[String],
        actual_owner_id: &str,
        credential_changes: &[String],
        mls_snapshot: Vec<u8>,
    ) -> Result<bool, String> {
        let changed_accounts = credential_changes
            .iter()
            .map(String::as_str)
            .collect::<std::collections::HashSet<_>>();
        if !valid_group_members(&members)
            || members.first().map(|member| member.id.as_str()) != Some(actual_owner_id)
            || !same_member_ids(&members, actual_member_ids)
            || changed_accounts.len() != credential_changes.len()
            || changed_accounts
                .iter()
                .any(|account_id| !actual_member_ids.iter().any(|id| id == account_id))
        {
            return Err(
                "The MLS commit does not match its authenticated roster or credential changes."
                    .into(),
            );
        }
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let conversation = data
            .conversations
            .iter_mut()
            .find(|conversation| conversation.id == group_id && conversation.is_group())
            .ok_or_else(|| "The local group conversation is unavailable.".to_string())?;
        if membership_version <= conversation.membership_version {
            return Ok(false);
        }
        if membership_version != conversation.membership_version + 1
            || conversation
                .members
                .first()
                .map(|member| member.id.as_str())
                != Some(actual_owner_id)
        {
            return Err("The group membership event is stale or out of sequence.".into());
        }
        conversation.members = members;
        conversation.membership_version = membership_version;
        data.mls_storage = mls_snapshot;
        if credential_changes.is_empty() {
            data.mls_credential_changes.remove(group_id);
        } else {
            let mut changed = credential_changes.to_vec();
            changed.sort();
            data.mls_credential_changes
                .insert(group_id.to_string(), changed);
        }
        self.persist(&data)?;
        Ok(true)
    }

    pub fn group_has_credential_change(
        &self,
        group_id: &str,
        account_id: &str,
    ) -> Result<bool, String> {
        self.data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())
            .map(|data| {
                data.mls_credential_changes
                    .get(group_id)
                    .is_some_and(|accounts| accounts.iter().any(|id| id == account_id))
            })
    }

    pub fn sync_friends(&self, friends: &[User]) -> Result<Vec<User>, String> {
        let mut usernames = std::collections::HashSet::new();
        let mut account_ids = std::collections::HashSet::new();
        for friend in friends {
            let username = friend.username.trim().to_ascii_lowercase();
            if username.is_empty()
                || !is_identity_public_key(&friend.id)
                || !usernames.insert(username)
                || !account_ids.insert(friend.id.to_ascii_lowercase())
            {
                return Err("The account API returned inconsistent friend identities.".into());
            }
        }
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let mut identities_changed = false;
        for friend in friends {
            let username = friend.username.trim().to_ascii_lowercase();
            let observed_public_key = friend.id.to_ascii_lowercase();
            match data.contact_identities.get_mut(&username) {
                Some(identity) if identity.observed_public_key != observed_public_key => {
                    if identity
                        .trusted_public_key
                        .as_ref()
                        .is_some_and(|trusted| trusted != &observed_public_key)
                    {
                        identity.status = IdentityTrustStatus::Changed;
                    } else if identity.status != IdentityTrustStatus::Changed
                        && identity.status != IdentityTrustStatus::Revoked
                    {
                        identity.status = IdentityTrustStatus::Unverified;
                    }
                    identity.observed_public_key = observed_public_key;
                    identities_changed = true;
                }
                Some(_) => {}
                None => {
                    data.contact_identities.insert(
                        username,
                        ContactIdentity {
                            observed_public_key,
                            trusted_public_key: None,
                            status: IdentityTrustStatus::Unverified,
                            previous_public_keys: Vec::new(),
                        },
                    );
                    identities_changed = true;
                }
            }
        }
        let new_friends = friends
            .iter()
            .filter(|friend| !data.known_friend_ids.contains(&friend.id))
            .cloned()
            .collect();
        let friend_ids: Vec<_> = friends.iter().map(|friend| friend.id.clone()).collect();
        if !data.friend_list_initialized || friend_ids != data.known_friend_ids {
            data.known_friend_ids = friend_ids;
            data.friend_list_initialized = true;
            identities_changed = true;
        }
        if identities_changed {
            self.persist(&data)?;
        }
        Ok(new_friends)
    }

    pub fn contact_identity(&self, friend: &User) -> Result<ContactIdentity, String> {
        self.data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())
            .map(|data| {
                let identity = data
                    .contact_identities
                    .get(&friend.username.trim().to_ascii_lowercase())
                    .or_else(|| {
                        data.contact_identities.values().find(|identity| {
                            identity.observed_public_key == friend.id
                                || identity.trusted_public_key.as_deref() == Some(&friend.id)
                        })
                    });
                identity.cloned().unwrap_or(ContactIdentity {
                    observed_public_key: friend.id.to_ascii_lowercase(),
                    trusted_public_key: None,
                    status: IdentityTrustStatus::Unverified,
                    previous_public_keys: Vec::new(),
                })
            })
    }

    pub fn verify_contact_identity(
        &self,
        friend: &User,
        presented_identity: &str,
    ) -> Result<(), String> {
        if !is_identity_public_key(&friend.id)
            || !crate::services::identity_verification::matches_presented_identity(
                presented_identity,
                &friend.id,
            )
        {
            return Err("The compared fingerprint or QR code does not match this contact.".into());
        }
        let username = friend.username.trim().to_ascii_lowercase();
        if username.is_empty() {
            return Err("The contact has no valid account name.".into());
        }
        let public_key = friend.id.to_ascii_lowercase();
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let identity = data
            .contact_identities
            .entry(username)
            .or_insert_with(|| ContactIdentity {
                observed_public_key: public_key.clone(),
                trusted_public_key: None,
                status: IdentityTrustStatus::Unverified,
                previous_public_keys: Vec::new(),
            });
        if identity.observed_public_key != public_key {
            return Err("The contact identity changed during verification. Refresh the friend list and compare again.".into());
        }
        if let Some(previous_key) = identity.trusted_public_key.replace(public_key.clone()) {
            if previous_key != public_key && !identity.previous_public_keys.contains(&previous_key)
            {
                identity.previous_public_keys.push(previous_key);
            }
        }
        identity.observed_public_key = public_key;
        identity.status = IdentityTrustStatus::Verified;
        self.persist(&data)
    }

    pub fn verify_contact_identity_after_live_acceptance(
        &self,
        friend: &User,
    ) -> Result<(), String> {
        if !is_identity_public_key(&friend.id) {
            return Err("The contact has an invalid public identity.".into());
        }
        let username = friend.username.trim().to_ascii_lowercase();
        if username.is_empty() {
            return Err("The contact has no valid account name.".into());
        }
        let public_key = friend.id.to_ascii_lowercase();
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let identity = data
            .contact_identities
            .entry(username)
            .or_insert_with(|| ContactIdentity {
                observed_public_key: public_key.clone(),
                trusted_public_key: None,
                status: IdentityTrustStatus::Unverified,
                previous_public_keys: Vec::new(),
            });
        if identity.observed_public_key != public_key {
            return Err("The contact identity changed during verification. Refresh the friend list and try again.".into());
        }
        if let Some(previous_key) = identity.trusted_public_key.replace(public_key.clone()) {
            if previous_key != public_key && !identity.previous_public_keys.contains(&previous_key)
            {
                identity.previous_public_keys.push(previous_key);
            }
        }
        identity.status = IdentityTrustStatus::Verified;
        self.persist(&data)
    }

    pub fn revoke_contact_verification(&self, friend: &User) -> Result<(), String> {
        let username = friend.username.trim().to_ascii_lowercase();
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let identity = data
            .contact_identities
            .get_mut(&username)
            .ok_or_else(|| "This contact has no verified identity to revoke.".to_string())?;
        if identity.status != IdentityTrustStatus::Verified {
            return Err("This contact is not currently verified.".into());
        }
        identity.status = IdentityTrustStatus::Revoked;
        self.persist(&data)
    }

    pub fn ensure_identity_not_changed(&self, friend: &User) -> Result<(), String> {
        let identity = self.contact_identity(friend)?;
        if identity.observed_public_key != friend.id.to_ascii_lowercase() {
            return Err(format!(
                "The key for @{} does not match the locally observed identity. Refresh and verify before communicating.",
                friend.username
            ));
        }
        match identity.status {
            IdentityTrustStatus::Changed => Err(format!(
                "The identity key for @{} changed. Compare and explicitly verify the new fingerprint before communicating.",
                friend.username
            )),
            IdentityTrustStatus::Revoked => Err(format!(
                "Identity verification for @{} was revoked. Verify the current fingerprint before communicating.",
                friend.username
            )),
            IdentityTrustStatus::Unverified | IdentityTrustStatus::Verified => Ok(()),
        }
    }

    pub fn ensure_identity_verified(&self, friend: &User) -> Result<(), String> {
        let identity = self.contact_identity(friend)?;
        let public_key = friend.id.to_ascii_lowercase();
        if identity.observed_public_key != public_key
            || identity.status != IdentityTrustStatus::Verified
            || identity.trusted_public_key.as_deref() != Some(public_key.as_str())
        {
            return Err(format!(
                "The identity for @{} must be independently verified before accepting its MLS credential change.",
                friend.username
            ));
        }
        Ok(())
    }

    pub fn conversation_for(&self, peer: &User) -> Result<Conversation, String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        if let Some(conversation) = data
            .conversations
            .iter()
            .find(|conversation| conversation.user_id == peer.id)
        {
            let mut conversation = conversation.clone();
            if conversation.is_closed {
                let stored = data
                    .conversations
                    .iter_mut()
                    .find(|stored| stored.id == conversation.id)
                    .ok_or_else(|| "The local conversation could not be found.".to_string())?;
                stored.is_closed = false;
                conversation.is_closed = false;
                self.persist(&data)?;
            }
            return Ok(conversation);
        }
        let now = timestamp()?;
        let conversation = Conversation::new(&new_id()?, &peer.id, &peer.name, "", &now);
        data.conversations.push(conversation.clone());
        self.persist(&data)?;
        Ok(conversation)
    }
}
