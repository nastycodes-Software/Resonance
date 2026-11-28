use super::*;

impl super::LocalChatStore {
    pub fn create_group(
        &self,
        id: &str,
        name: &str,
        members: &[User],
    ) -> Result<Conversation, String> {
        self.create_group_at_version(id, name, members, 1)
    }

    pub fn create_group_at_version(
        &self,
        id: &str,
        name: &str,
        members: &[User],
        membership_version: u64,
    ) -> Result<Conversation, String> {
        if id.len() != 32
            || !id.bytes().all(|byte| byte.is_ascii_hexdigit())
            || membership_version == 0
        {
            return Err("The group identifier is invalid.".into());
        }
        if name.trim().is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control)
        {
            return Err("Group names must contain 1-64 visible characters.".into());
        }
        if !(3..=12).contains(&members.len()) {
            return Err("A group must have 3-12 members, including you.".into());
        }
        let mut member_ids = std::collections::HashSet::new();
        if members.iter().any(|member| {
            member.id.is_empty()
                || member.name.trim().is_empty()
                || !member_ids.insert(member.id.as_str())
        }) {
            return Err("The group members are invalid or duplicated.".into());
        }

        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        if let Some(existing) = data
            .conversations
            .iter()
            .find(|conversation| conversation.id == id)
            .cloned()
        {
            let existing_ids: std::collections::HashSet<_> = existing
                .members
                .iter()
                .map(|member| member.id.as_str())
                .collect();
            if !existing.is_group() || existing.name != name || existing_ids != member_ids {
                return Err("The group identifier conflicts with another conversation.".into());
            }
            if existing.is_closed {
                let stored = data
                    .conversations
                    .iter_mut()
                    .find(|conversation| conversation.id == id)
                    .ok_or_else(|| {
                        "The local group conversation could not be found.".to_string()
                    })?;
                stored.is_closed = false;
                let reopened = stored.clone();
                self.persist(&data)?;
                return Ok(reopened);
            }
            return Ok(existing);
        }

        let now = timestamp()?;
        let mut conversation = Conversation::new(id, "", name, "", &now);
        conversation.members = members.to_vec();
        conversation.membership_version = membership_version;
        data.conversations.push(conversation.clone());
        self.persist(&data)?;
        Ok(conversation)
    }

    pub fn update_group_from_welcome(
        &self,
        group_id: &str,
        membership_version: u64,
        members: Vec<User>,
    ) -> Result<bool, String> {
        if membership_version == 0 || !valid_group_members(&members) {
            return Err("The MLS Welcome roster is invalid.".into());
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
        if conversation
            .members
            .first()
            .map(|member| member.id.as_str())
            != members.first().map(|member| member.id.as_str())
        {
            return Err("The MLS Welcome has a different group owner.".into());
        }
        if membership_version < conversation.membership_version {
            return Ok(false);
        }
        if membership_version == conversation.membership_version {
            if !same_member_ids(
                &conversation.members,
                &members.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            ) {
                return Err("The MLS Welcome conflicts with the current group version.".into());
            }
            return Ok(false);
        }
        conversation.members = members;
        conversation.membership_version = membership_version;
        self.persist(&data)?;
        Ok(true)
    }

    pub fn add_group_message(
        &self,
        message: Message,
        group_id: &str,
        group_name: &str,
        members: &[User],
    ) -> Result<(), String> {
        self.add_group_message_with_mls_snapshot(message, group_id, group_name, members, None)
    }

    pub fn add_group_message_with_mls_snapshot(
        &self,
        mut message: Message,
        group_id: &str,
        group_name: &str,
        members: &[User],
        mls_snapshot: Option<Vec<u8>>,
    ) -> Result<(), String> {
        let conversation = self.create_group(group_id, group_name, members)?;
        message.conversation_id = conversation.id.clone();
        if message.is_mine && message.group_deliveries.is_empty() {
            message.group_deliveries = members
                .iter()
                .filter(|member| member.id != message.author_id)
                .map(|member| GroupRecipientDelivery {
                    recipient_id: member.id.clone(),
                    state: RecipientDeliveryState::Pending,
                    api_accepted: false,
                    api_failure_permanent: false,
                    attempts: 0,
                    next_attempt_at: None,
                    delivered_at: None,
                    read_at: None,
                    last_error: None,
                    device_available: false,
                    active_devices: 0,
                    pending_devices: 0,
                    delivered_devices: 0,
                    failed_devices: 0,
                    rejected_devices: 0,
                    expired_devices: 0,
                })
                .collect();
        }
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let conversation = data
            .conversations
            .iter_mut()
            .find(|existing| existing.id == group_id)
            .ok_or_else(|| "The local group conversation could not be found.".to_string())?;
        conversation.preview = message.preview();
        conversation.updated_at = message.sent_at.clone();
        if !data.upsert_message(message) {
            return Ok(());
        }
        if let Some(snapshot) = mls_snapshot {
            data.mls_storage = snapshot;
        }
        sort_conversations_newest_first(&mut data.conversations);
        self.persist(&data)
    }

    pub fn add_message(&self, message: Message, peer: &User) -> Result<(), String> {
        self.add_message_with_mls_snapshot(message, peer, None)
    }

    pub fn add_message_with_mls_snapshot(
        &self,
        message: Message,
        peer: &User,
        mls_snapshot: Option<Vec<u8>>,
    ) -> Result<(), String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let conversation = if let Some(conversation) = data
            .conversations
            .iter_mut()
            .find(|conversation| conversation.user_id == peer.id)
        {
            conversation
        } else {
            let now = timestamp()?;
            data.conversations.push(Conversation::new(
                &new_id()?,
                &peer.id,
                &peer.name,
                "",
                &now,
            ));
            data.conversations
                .last_mut()
                .ok_or_else(|| "Could not create a local conversation.".to_string())?
        };
        let conversation_id = conversation.id.clone();
        conversation.preview = message.preview();
        conversation.updated_at = message.sent_at.clone();
        let mut message = message;
        message.conversation_id = conversation_id;
        if !data.upsert_message(message) {
            return Ok(());
        }
        if let Some(snapshot) = mls_snapshot {
            data.mls_storage = snapshot;
        }
        sort_conversations_newest_first(&mut data.conversations);
        self.persist(&data)
    }

    pub fn set_delivery_state(&self, message_id: &str, state: &str) -> Result<(), String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let message = data
            .message_mut(message_id)
            .ok_or_else(|| "The local message could not be found.".to_string())?;
        message.delivery_state = state.to_string();
        if state == "relayed" {
            message.last_queued_at = Some(timestamp()?);
        }
        self.persist(&data)
    }

    pub fn update_group_delivery(
        &self,
        message_id: &str,
        delivery: GroupRecipientDelivery,
    ) -> Result<(), String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let message = data
            .message_mut(message_id)
            .ok_or_else(|| "The local group message could not be found.".to_string())?;
        if !message.is_mine || message.group_deliveries.is_empty() {
            return Err("The local message has no group delivery recipients.".into());
        }
        let existing_index = message
            .group_deliveries
            .iter()
            .position(|existing| existing.recipient_id == delivery.recipient_id);
        let mut changed = if let Some(index) = existing_index {
            let existing = &mut message.group_deliveries[index];
            let mut updated = delivery;
            if existing.state == RecipientDeliveryState::Delivered
                && updated.state != RecipientDeliveryState::Delivered
            {
                updated.state = RecipientDeliveryState::Delivered;
                updated.delivered_at = existing.delivered_at.clone().or(updated.delivered_at);
                updated.read_at = existing.read_at.clone().or(updated.read_at);
            }
            if *existing == updated {
                false
            } else {
                *existing = updated;
                true
            }
        } else {
            message.group_deliveries.push(delivery);
            true
        };
        let previous_message_state = message.delivery_state.clone();
        let previous_delivered_at = message.delivered_at.clone();
        let previous_read_at = message.read_at.clone();
        refresh_group_message_state(message);
        changed |= message.delivery_state != previous_message_state
            || message.delivered_at != previous_delivered_at
            || message.read_at != previous_read_at;
        if changed { self.persist(&data) } else { Ok(()) }
    }

    pub fn retry_group_delivery(&self, message_id: &str) -> Result<(), String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let message = data
            .message_mut(message_id)
            .ok_or_else(|| "The local group message could not be found.".to_string())?;
        let mut retryable = false;
        for recipient in &mut message.group_deliveries {
            if recipient.state == RecipientDeliveryState::Failed
                || (recipient.state == RecipientDeliveryState::Delivered
                    && !recipient.api_accepted
                    && !recipient.api_failure_permanent
                    && recipient.attempts >= 5)
            {
                if recipient.state == RecipientDeliveryState::Failed {
                    recipient.state = RecipientDeliveryState::Pending;
                }
                recipient.api_accepted = false;
                recipient.api_failure_permanent = false;
                recipient.attempts = 0;
                recipient.next_attempt_at = None;
                recipient.last_error = None;
                retryable = true;
            }
        }
        if !retryable {
            return Err("The group message has no retryable recipients.".into());
        }
        refresh_group_message_state(message);
        message.last_queued_at = None;
        self.persist(&data)
    }

    pub fn update_receipt(
        &self,
        message_id: &str,
        delivered_at: Option<String>,
        read_at: Option<String>,
    ) -> Result<(), String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let message = data
            .message_mut(message_id)
            .ok_or_else(|| "The local message could not be found.".to_string())?;
        let mut changed = false;
        if let Some(delivered_at) = delivered_at
            && message.delivered_at.is_none()
        {
            message.delivered_at = Some(delivered_at);
            message.delivery_state = "delivered".into();
            changed = true;
        }
        if let Some(read_at) = read_at
            && message.read_at.is_none()
        {
            message.read_at = Some(read_at);
            changed = true;
        }
        if changed { self.persist(&data) } else { Ok(()) }
    }

    pub fn mark_delivered(&self, message_id: &str) -> Result<String, String> {
        if let Some(delivered_at) = self
            .get_message(message_id)?
            .delivered_at
            .clone()
        {
            return Ok(delivered_at);
        }
        let delivered_at = timestamp()?;
        self.update_receipt(message_id, Some(delivered_at.clone()), None)?;
        Ok(delivered_at)
    }

    pub fn mark_conversation_read(&self, conversation_id: &str) -> Result<Vec<String>, String> {
        let read_at = timestamp()?;
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let mut message_ids = Vec::new();
        let mut updated = false;
        for message in &mut data.messages {
            if message.conversation_id == conversation_id
                && !message.is_mine
                && !message.deleted
                && message.read_at.is_none()
            {
                message.read_at = Some(read_at.clone());
                updated = true;
                if message.delivery_state != "received_direct" {
                    message_ids.push(message.id.clone());
                }
            }
        }
        if updated {
            self.persist(&data)?;
        }
        Ok(message_ids)
    }

    pub fn close_conversation(&self, conversation_id: &str) -> Result<(), String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let conversation = data
            .conversations
            .iter_mut()
            .find(|conversation| conversation.id == conversation_id)
            .ok_or_else(|| "The local conversation could not be found.".to_string())?;
        conversation.is_closed = true;
        self.persist(&data)
    }

    pub fn delete_message(&self, message_id: &str) -> Result<(), String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let snapshot = data
            .message(message_id)
            .cloned()
            .ok_or_else(|| "The local message could not be found.".to_string())?;
        if !snapshot.is_mine {
            return Err("Only your own messages can be deleted.".into());
        }
        let attachment_ids = snapshot
            .attachments()
            .map(|attachment| attachment.attachment_id.clone())
            .collect::<Vec<_>>();
        let conversation_id = snapshot.conversation_id.clone();
        let message = data
            .message_mut(message_id)
            .ok_or_else(|| "The local message could not be found.".to_string())?;
        message.body.clear();
        message.attachment = None;
        message.attachments.clear();
        message.deleted = true;
        if let Some(conversation) = data
            .conversations
            .iter_mut()
            .find(|conversation| conversation.id == conversation_id)
        {
            conversation.preview = "Message deleted".into();
        }
        let unreferenced_ids = attachment_ids
            .into_iter()
            .filter(|id| {
                !data
                    .messages
                    .iter()
                    .flat_map(Message::attachments)
                    .any(|attachment| attachment.attachment_id == *id)
            })
            .collect::<Vec<_>>();
        for id in &unreferenced_ids {
            data.attachment_transfer_receipts.remove(id);
        }
        self.persist(&data)?;
        drop(data);
        self.remove_attachment_files(&unreferenced_ids)
    }

    pub fn edit_message(&self, message_id: &str, body: &str) -> Result<(), String> {
        if body.trim().is_empty() {
            return Err("A message cannot be empty.".into());
        }
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let message = data
            .message_mut(message_id)
            .ok_or_else(|| "The local message could not be found.".to_string())?;
        if !message.is_mine || message.deleted {
            return Err("Only your own active messages can be edited.".into());
        }
        let conversation_id = message.conversation_id.clone();
        message.body = body.to_string();
        let latest_preview = data
            .messages
            .iter()
            .filter(|message| message.conversation_id == conversation_id)
            .max_by(|left, right| left.sent_at.cmp(&right.sent_at))
            .map(|latest_message| {
                if latest_message.deleted {
                    "Message deleted".into()
                } else {
                    latest_message.body.clone()
                }
            });
        if let Some(conversation) = data
            .conversations
            .iter_mut()
            .find(|conversation| conversation.id == conversation_id)
            && let Some(latest_preview) = latest_preview
        {
            conversation.preview = latest_preview;
        }
        self.persist(&data)
    }

    pub fn delete_conversation(&self, conversation_id: &str) -> Result<(), String> {
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let removed_attachment_ids = data
            .messages
            .iter()
            .filter(|message| message.conversation_id == conversation_id)
            .flat_map(Message::attachments)
            .map(|attachment| attachment.attachment_id.clone())
            .collect::<Vec<_>>();
        data.conversations
            .retain(|conversation| conversation.id != conversation_id);
        data.messages
            .retain(|message| message.conversation_id != conversation_id);
        data.rebuild_message_index();
        data.mls_welcomes.remove(conversation_id);
        let unreferenced_ids = removed_attachment_ids
            .into_iter()
            .filter(|id| {
                !data
                    .messages
                    .iter()
                    .flat_map(Message::attachments)
                    .any(|attachment| attachment.attachment_id == *id)
            })
            .collect::<Vec<_>>();
        for id in &unreferenced_ids {
            data.attachment_transfer_receipts.remove(id);
        }
        self.persist(&data)?;
        drop(data);
        self.remove_attachment_files(&unreferenced_ids)
    }
}
