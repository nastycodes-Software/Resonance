use super::*;

impl super::LocalChatStore {
    pub fn save_attachment_ciphertext(&self, id: &str, ciphertext: &[u8]) -> Result<(), String> {
        let _write_guard = self
            .write_lock
            .lock()
            .map_err(|_| "Local chat storage is unavailable.".to_string())?;
        self.ensure_not_deleted()?;
        if !crate::services::attachment::valid_id(id)
            || ciphertext.len() < 16
            || ciphertext.len() > MAX_ATTACHMENT_CIPHERTEXT_BYTES
        {
            return Err("The encrypted attachment data is invalid.".into());
        }
        let directory = self.attachments_directory()?;
        fs::create_dir_all(&directory)
            .map_err(|error| format!("Could not create the local attachment directory: {error}"))?;
        let temporary_path = directory.join(format!("{id}.tmp"));
        let final_path = directory.join(id);
        let mut file = fs::File::create(&temporary_path)
            .map_err(|error| format!("Could not save the encrypted attachment: {error}"))?;
        file.write_all(ciphertext)
            .map_err(|error| format!("Could not save the encrypted attachment: {error}"))?;
        file.sync_all()
            .map_err(|error| format!("Could not persist the encrypted attachment: {error}"))?;
        fs::rename(&temporary_path, &final_path)
            .map_err(|error| format!("Could not finalize the encrypted attachment: {error}"))
    }

    pub fn attachment_download_offset(&self, id: &str) -> Result<u64, String> {
        if !crate::services::attachment::valid_id(id) {
            return Err("The attachment identifier is invalid.".into());
        }
        let path = self.attachments_directory()?.join(format!("{id}.part"));
        match fs::metadata(path) {
            Ok(metadata) if metadata.len() <= MAX_ATTACHMENT_CIPHERTEXT_BYTES as u64 => {
                Ok(metadata.len())
            }
            Ok(_) => Err("The partial attachment exceeds the permitted size.".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(format!("Could not inspect the partial attachment: {error}")),
        }
    }

    pub fn read_attachment_ciphertext(&self, id: &str) -> Result<Vec<u8>, String> {
        if !crate::services::attachment::valid_id(id) {
            return Err("The attachment identifier is invalid.".into());
        }
        let path = self.attachments_directory()?.join(id);
        let metadata = fs::metadata(&path)
            .map_err(|error| format!("Could not inspect the encrypted attachment: {error}"))?;
        if metadata.len() < 16 || metadata.len() > MAX_ATTACHMENT_CIPHERTEXT_BYTES as u64 {
            return Err("The encrypted attachment has an invalid size.".into());
        }
        fs::read(path).map_err(|error| format!("Could not read the encrypted attachment: {error}"))
    }

    pub fn has_attachment_ciphertext(&self, id: &str) -> Result<bool, String> {
        if !crate::services::attachment::valid_id(id) {
            return Ok(false);
        }
        match fs::metadata(self.attachments_directory()?.join(id)) {
            Ok(metadata) => Ok(
                metadata.len() >= 16 && metadata.len() <= MAX_ATTACHMENT_CIPHERTEXT_BYTES as u64
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(format!(
                "Could not inspect the encrypted attachment: {error}"
            )),
        }
    }

    pub fn attachment_ciphertext_chunk(
        &self,
        id: &str,
        offset: u64,
        requested_size: usize,
    ) -> Result<(u64, Vec<u8>), String> {
        if !crate::services::attachment::valid_id(id)
            || requested_size == 0
            || requested_size > MAX_ATTACHMENT_CHUNK_BYTES
        {
            return Err("The encrypted attachment chunk request is invalid.".into());
        }
        let path = self.attachments_directory()?.join(id);
        let mut file = fs::File::open(&path)
            .map_err(|_| "The encrypted attachment is not available on this peer.".to_string())?;
        let total_size = file
            .metadata()
            .map_err(|error| format!("Could not inspect the encrypted attachment: {error}"))?
            .len();
        if total_size < 16
            || total_size > MAX_ATTACHMENT_CIPHERTEXT_BYTES as u64
            || offset > total_size
        {
            return Err("The encrypted attachment has an invalid size or offset.".into());
        }
        file.seek(SeekFrom::Start(offset))
            .map_err(|error| format!("Could not seek the encrypted attachment: {error}"))?;
        let remaining = (total_size - offset).min(requested_size as u64) as usize;
        let mut chunk = vec![0u8; remaining];
        file.read_exact(&mut chunk)
            .map_err(|error| format!("Could not read the encrypted attachment: {error}"))?;
        Ok((total_size, chunk))
    }

    pub fn record_attachment_chunk_served(
        &self,
        id: &str,
        peer_id: &str,
        offset: u64,
        total_size: u64,
        chunk_size: usize,
    ) -> Result<(), String> {
        if !crate::services::attachment::valid_id(id)
            || peer_id.len() != 64
            || !peer_id.bytes().all(|byte| byte.is_ascii_hexdigit())
            || total_size < 16
            || total_size > MAX_ATTACHMENT_CIPHERTEXT_BYTES as u64
            || chunk_size == 0
            || chunk_size > MAX_ATTACHMENT_CHUNK_BYTES
            || offset.saturating_add(chunk_size as u64) > total_size
        {
            return Err("The served attachment chunk is invalid.".into());
        }
        let mut progress = self
            .attachment_serving_progress
            .lock()
            .map_err(|_| "Attachment transfer progress is unavailable.".to_string())?;
        let key = (id.to_string(), peer_id.to_string());
        if !progress.contains_key(&key) && progress.len() >= 512 {
            progress.clear();
        }
        let entry = progress
            .entry(key)
            .or_insert_with(|| AttachmentServingProgress {
                ranges: Vec::new(),
                total_size,
                started: Instant::now(),
            });
        if entry.total_size != total_size {
            return Err("The peer requested inconsistent attachment sizes.".into());
        }
        let mut ranges = std::mem::take(&mut entry.ranges);
        ranges.push((offset, offset.saturating_add(chunk_size as u64)));
        ranges.sort_unstable_by_key(|range| range.0);
        for (start, end) in ranges {
            if let Some((_, previous_end)) = entry.ranges.last_mut()
                && start <= *previous_end
            {
                *previous_end = (*previous_end).max(end);
            } else {
                entry.ranges.push((start, end));
            }
        }
        Ok(())
    }

    pub fn attachment_serving_progress(&self, id: &str) -> Result<Option<(u64, u64, u64)>, String> {
        let progress = self
            .attachment_serving_progress
            .lock()
            .map_err(|_| "Attachment transfer progress is unavailable.".to_string())?;
        let mut best = None;
        for ((attachment_id, _), entry) in progress.iter() {
            if attachment_id != id {
                continue;
            }
            let transferred = entry
                .ranges
                .iter()
                .map(|(start, end)| end.saturating_sub(*start))
                .sum::<u64>();
            let elapsed = entry.started.elapsed().as_secs_f64().max(0.001);
            let speed = (transferred as f64 / elapsed) as u64;
            let candidate = (transferred, entry.total_size, speed);
            if best.is_none_or(|current: (u64, u64, u64)| candidate.0 > current.0) {
                best = Some(candidate);
            }
        }
        Ok(best)
    }

    pub fn append_attachment_download_chunk(
        &self,
        id: &str,
        offset: u64,
        total_size: u64,
        chunk: &[u8],
    ) -> Result<(), String> {
        let _write_guard = self
            .write_lock
            .lock()
            .map_err(|_| "Local chat storage is unavailable.".to_string())?;
        self.ensure_not_deleted()?;
        if !crate::services::attachment::valid_id(id)
            || total_size < 16
            || total_size > MAX_ATTACHMENT_CIPHERTEXT_BYTES as u64
            || chunk.is_empty()
            || chunk.len() > MAX_ATTACHMENT_CHUNK_BYTES
            || offset.saturating_add(chunk.len() as u64) > total_size
        {
            return Err("The received encrypted attachment chunk is invalid.".into());
        }
        let directory = self.attachments_directory()?;
        fs::create_dir_all(&directory)
            .map_err(|error| format!("Could not create the local attachment directory: {error}"))?;
        let path = directory.join(format!("{id}.part"));
        let mut file = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|error| format!("Could not persist the attachment transfer: {error}"))?;
        let current_size = file
            .metadata()
            .map_err(|error| format!("Could not inspect the attachment transfer: {error}"))?
            .len();
        if offset > current_size {
            return Err("The attachment transfer cannot resume at the requested offset.".into());
        }
        if offset < current_size {
            let mut existing = vec![0u8; chunk.len()];
            file.seek(SeekFrom::Start(offset))
                .and_then(|_| file.read_exact(&mut existing))
                .map_err(|error| format!("Could not verify the attachment transfer: {error}"))?;
            if existing != chunk {
                return Err("The resumed attachment chunk conflicts with local data.".into());
            }
            return Ok(());
        }
        file.seek(SeekFrom::End(0))
            .and_then(|_| file.write_all(chunk))
            .and_then(|_| file.sync_all())
            .map_err(|error| format!("Could not persist the attachment transfer: {error}"))
    }

    pub fn finish_attachment_download(
        &self,
        metadata: &crate::services::attachment::AttachmentMetadata,
    ) -> Result<(), String> {
        let _write_guard = self
            .write_lock
            .lock()
            .map_err(|_| "Local chat storage is unavailable.".to_string())?;
        self.ensure_not_deleted()?;
        crate::services::attachment::validate_metadata(metadata)?;
        let expected_size = metadata.size as u64 + 16;
        let id = &metadata.attachment_id;
        let directory = self.attachments_directory()?;
        let partial_path = directory.join(format!("{id}.part"));
        let final_path = directory.join(id);
        let actual_size = fs::metadata(&partial_path)
            .map_err(|error| format!("Could not inspect the completed attachment: {error}"))?
            .len();
        if actual_size != expected_size {
            return Err("The attachment transfer is incomplete.".into());
        }
        let ciphertext = fs::read(&partial_path)
            .map_err(|error| format!("Could not read the completed attachment: {error}"))?;
        if let Err(error) = crate::services::attachment::decrypt(metadata, &ciphertext) {
            fs::remove_file(&partial_path).map_err(|cleanup_error| {
                format!(
                    "{error} Could not remove the unauthenticated partial file: {cleanup_error}"
                )
            })?;
            return Err(error);
        }
        if final_path.exists() {
            let existing = self.read_attachment_ciphertext(id)?;
            crate::services::attachment::decrypt(metadata, &existing)?;
            fs::remove_file(&partial_path)
                .map_err(|error| format!("Could not clean up the duplicate transfer: {error}"))?;
            return Ok(());
        }
        fs::rename(&partial_path, &final_path)
            .map_err(|error| format!("Could not finalize the attachment transfer: {error}"))
    }

    pub fn can_serve_attachment(
        &self,
        id: &str,
        peer_id: &str,
        conversation_id: &str,
    ) -> Result<bool, String> {
        if !crate::services::attachment::valid_id(id)
            || !crate::services::attachment::valid_id(conversation_id)
        {
            return Ok(false);
        }
        let account_id = self.account_id.as_deref();
        let data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        Ok(data.messages.iter().any(|message| {
            message.is_mine
                && !message.deleted
                && message.attachments().any(|attachment| {
                    attachment.attachment_id == id
                        && attachment.binding.as_ref().is_none_or(|binding| {
                            binding.conversation_id == conversation_id
                                && Some(binding.sender_id.as_str()) == account_id
                                && binding
                                    .participants
                                    .iter()
                                    .any(|participant| participant == peer_id)
                        })
                })
                && data
                    .conversations
                    .iter()
                    .find(|conversation| {
                        if conversation.id != message.conversation_id {
                            false
                        } else if conversation.is_group() {
                            conversation.id == conversation_id
                        } else {
                            account_id.is_some_and(|account_id| {
                                crate::services::mls::MlsService::direct_group_id(
                                    account_id,
                                    &conversation.user_id,
                                )
                                .is_ok_and(|id| id == conversation_id)
                            })
                        }
                    })
                    .is_some_and(|conversation| {
                        if conversation.is_group() {
                            conversation
                                .members
                                .iter()
                                .any(|member| member.id == peer_id)
                        } else {
                            conversation.user_id == peer_id
                        }
                    })
        }))
    }

    pub fn record_attachment_transfer_receipt(
        &self,
        id: &str,
        peer_id: &str,
        conversation_id: &str,
    ) -> Result<(), String> {
        if !self.can_serve_attachment(id, peer_id, conversation_id)? {
            return Err("The peer cannot confirm this attachment transfer.".into());
        }
        let mut data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let receipts = data
            .attachment_transfer_receipts
            .entry(id.to_string())
            .or_default();
        if !receipts.iter().any(|receipt| receipt == peer_id) {
            receipts.push(peer_id.to_string());
            self.persist(&data)?;
        }
        Ok(())
    }

    pub fn attachment_transfer_receipt_status(
        &self,
        id: &str,
    ) -> Result<Option<(usize, usize)>, String> {
        let data = self
            .data
            .lock()
            .map_err(|_| "Local chat history is unavailable.".to_string())?;
        let Some((message, metadata)) = data.messages.iter().find_map(|message| {
            message
                .is_mine
                .then(|| {
                    message
                        .attachments()
                        .find(|attachment| attachment.attachment_id == id)
                        .map(|metadata| (message, metadata))
                })
                .flatten()
        }) else {
            return Ok(None);
        };
        let Some(conversation) = data
            .conversations
            .iter()
            .find(|conversation| conversation.id == message.conversation_id)
        else {
            return Ok(None);
        };
        let expected_recipients = if let Some(binding) = metadata.binding.as_ref() {
            if binding.sender_id != message.author_id {
                return Ok(None);
            }
            binding
                .participants
                .iter()
                .filter(|participant| participant.as_str() != binding.sender_id)
                .filter(|participant| {
                    if conversation.is_group() {
                        conversation
                            .members
                            .iter()
                            .any(|member| member.id == participant.as_str())
                    } else {
                        conversation.user_id == participant.as_str()
                    }
                })
                .cloned()
                .collect::<Vec<_>>()
        } else {
            if conversation.is_group() {
                conversation
                    .members
                    .iter()
                    .filter(|member| member.id != message.author_id)
                    .map(|member| member.id.clone())
                    .collect()
            } else if conversation.user_id != message.author_id {
                vec![conversation.user_id.clone()]
            } else {
                Vec::new()
            }
        };
        if expected_recipients.is_empty() {
            return Ok(None);
        }
        let receipts = data
            .attachment_transfer_receipts
            .get(id)
            .cloned()
            .unwrap_or_default();
        let confirmed = expected_recipients
            .iter()
            .filter(|recipient| receipts.iter().any(|receipt| receipt == *recipient))
            .count();
        Ok(Some((confirmed, expected_recipients.len())))
    }

    fn attachments_directory(&self) -> Result<PathBuf, String> {
        let account_id = self
            .account_id
            .as_deref()
            .ok_or_else(|| "Local attachment storage is unavailable.".to_string())?;
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| "Local attachment storage is unavailable.".to_string())?;
        let file_name = format!("{account_id}.attachments");
        Ok(path.with_file_name(file_name))
    }

    pub(crate) fn remove_attachment_files(&self, attachment_ids: &[String]) -> Result<(), String> {
        if self.account_id.is_none() || attachment_ids.is_empty() {
            return Ok(());
        }
        let directory = self.attachments_directory()?;
        if !directory.exists() {
            return Ok(());
        }
        for id in attachment_ids {
            if !crate::services::attachment::valid_id(id) {
                return Err("The attachment identifier is invalid during cleanup.".into());
            }
            for path in [directory.join(id), directory.join(format!("{id}.part"))] {
                match fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(format!("Could not clean up attachment data: {error}"));
                    }
                }
            }
        }
        let mut progress = self
            .attachment_serving_progress
            .lock()
            .map_err(|_| "Attachment transfer progress is unavailable.".to_string())?;
        progress.retain(|(attachment_id, _), _| {
            !attachment_ids
                .iter()
                .any(|removed_id| removed_id == attachment_id)
        });
        Ok(())
    }
}
