use super::*;

    #[test]
    fn conversation_history_is_saved_and_reloaded_from_the_device() {
        let directory =
            std::env::temp_dir().join(format!("resonance-chat-test-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let peer = User::new("peer-id", "peer", "Peer", "P", 0x123456, "Online");
        let identity_key = b"test identity private key";
        let store = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        let conversation = store.conversation_for(&peer).unwrap();
        store
            .add_message_with_mls_snapshot(
                Message::new(
                    "message-id",
                    &conversation.id,
                    "me",
                    "Me",
                    "hello",
                    "1",
                    true,
                ),
                &peer,
                Some(b"committed mls state".to_vec()),
            )
            .unwrap();
        drop(store);

        let on_disk = fs::read(&path).unwrap();
        assert!(on_disk.starts_with(FILE_MAGIC));
        assert!(!on_disk.windows(5).any(|window| window == b"hello"));
        let reloaded = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        assert_eq!(reloaded.messages().unwrap()[0].body, "hello");
        assert_eq!(reloaded.conversations().unwrap()[0].preview, "hello");
        assert_eq!(
            reloaded.mls_storage_snapshot().unwrap(),
            b"committed mls state"
        );
        drop(reloaded);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn unchanged_group_delivery_does_not_rewrite_chat_history() {
        let directory = std::env::temp_dir().join(format!(
            "resonance-group-delivery-noop-{}",
            new_id().unwrap()
        ));
        let path = directory.join("local.json");
        let identity_key = b"group delivery identity key";
        let owner = User::new(&"1".repeat(64), "owner", "Owner", "O", 0x123456, "Online");
        let first = User::new(&"2".repeat(64), "first", "First", "F", 0x123456, "Online");
        let second = User::new(&"3".repeat(64), "second", "Second", "S", 0x123456, "Online");
        let group_id = "0123456789abcdef0123456789abcdef";
        let store = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        let mut message = Message::new(
            "group-message",
            group_id,
            &owner.id,
            &owner.name,
            "hello",
            "1",
            true,
        );
        message.delivery_state = "relayed".into();
        store
            .add_group_message(message, group_id, "Group", &[owner, first, second])
            .unwrap();
        let delivery = store.messages().unwrap()[0].group_deliveries[0].clone();
        store
            .update_group_delivery("group-message", delivery.clone())
            .unwrap();
        let before = fs::read(&path).unwrap();

        store
            .update_group_delivery("group-message", delivery)
            .unwrap();

        assert_eq!(fs::read(&path).unwrap(), before);
        drop(store);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn group_delivery_failures_remain_per_recipient_and_retry_after_restart() {
        let directory =
            std::env::temp_dir().join(format!("resonance-group-delivery-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let identity_key = b"group delivery identity key";
        let owner = User::new(&"1".repeat(64), "owner", "Owner", "O", 0x123456, "Online");
        let first = User::new(&"2".repeat(64), "first", "First", "F", 0x123456, "Online");
        let second = User::new(&"3".repeat(64), "second", "Second", "S", 0x123456, "Online");
        let group_id = "0123456789abcdef0123456789abcdef";
        let store = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        let mut message = Message::new(
            "group-message",
            group_id,
            &owner.id,
            &owner.name,
            "hello",
            "1",
            true,
        );
        message.delivery_state = "relayed".into();
        store
            .add_group_message(
                message,
                group_id,
                "Group",
                &[owner, first.clone(), second.clone()],
            )
            .unwrap();
        let mut deliveries = store.messages().unwrap()[0].group_deliveries.clone();
        deliveries[1].attempts = 2;
        deliveries[1].next_attempt_at = Some("2000000000".into());
        store
            .update_group_delivery("group-message", deliveries[1].clone())
            .unwrap();
        let mut first_delivery = deliveries[0].clone();
        first_delivery.state = RecipientDeliveryState::Failed;
        first_delivery.attempts = 5;
        first_delivery.last_error = Some("temporary network failure".into());
        store
            .update_group_delivery("group-message", first_delivery)
            .unwrap();

        let message = store.messages().unwrap().remove(0);
        assert_eq!(message.delivery_state, "relayed");
        assert_eq!(
            message.group_deliveries[0].state,
            RecipientDeliveryState::Failed
        );
        assert_eq!(
            message.group_deliveries[1].state,
            RecipientDeliveryState::Pending
        );
        assert_eq!(message.group_deliveries[1].attempts, 2);
        assert_eq!(
            message.group_deliveries[1].next_attempt_at.as_deref(),
            Some("2000000000")
        );
        drop(store);

        let reloaded = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        reloaded.retry_group_delivery("group-message").unwrap();
        let retried = reloaded.messages().unwrap().remove(0);
        assert_eq!(retried.delivery_state, "relayed");
        assert!(
            retried
                .group_deliveries
                .iter()
                .all(|delivery| delivery.state == RecipientDeliveryState::Pending)
        );
        assert_eq!(retried.group_deliveries[0].attempts, 0);
        assert_eq!(retried.group_deliveries[1].attempts, 2);
        assert_eq!(
            retried.group_deliveries[1].next_attempt_at.as_deref(),
            Some("2000000000")
        );

        drop(reloaded);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn pending_inbound_relays_survive_restart_and_are_removed_idempotently() {
        let directory =
            std::env::temp_dir().join(format!("resonance-inbound-test-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let identity_key = b"inbound test identity key";
        let store = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        let envelope = RelayEnvelope {
            message_id: "1".repeat(32),
            sender_id: "a".repeat(64),
            recipient_id: "b".repeat(64),
            group_id: None,
            sent_at: "123".into(),
            ephemeral_public_key: "c".repeat(64),
            nonce: "d".repeat(24),
            ciphertext: "e".repeat(64),
            signature: "f".repeat(128),
        };
        store
            .save_pending_inbound_relay(&envelope.sender_id, &envelope, None, None)
            .unwrap();
        store
            .save_pending_inbound_relay(&envelope.sender_id, &envelope, None, None)
            .unwrap();
        drop(store);

        let restored = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        assert_eq!(
            restored.pending_inbound_relays().unwrap(),
            vec![PendingInboundRelay {
                sender_public_key: envelope.sender_id.clone(),
                envelope: envelope.clone(),
                lease_token: None,
                queue_sequence: None,
            }]
        );
        restored
            .remove_pending_inbound_relay(&envelope.message_id)
            .unwrap();
        restored
            .remove_pending_inbound_relay(&envelope.message_id)
            .unwrap();
        assert!(restored.pending_inbound_relays().unwrap().is_empty());
        drop(restored);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn device_identity_is_stable_and_stored_only_in_encrypted_chat_data() {
        let directory =
            std::env::temp_dir().join(format!("resonance-device-id-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let identity_key = b"device identity encryption key";
        let store = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        let first = store.device_identity().unwrap();
        assert_eq!(first.id.len(), 32);
        assert_eq!(first.secret.len(), 64);
        assert_ne!(first.id, first.secret[..32]);
        drop(store);

        let on_disk = fs::read(&path).unwrap();
        assert!(
            !on_disk
                .windows(first.id.len())
                .any(|window| window == first.id.as_bytes())
        );
        assert!(
            !on_disk
                .windows(first.secret.len())
                .any(|window| window == first.secret.as_bytes())
        );
        let restored = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        assert!(restored.device_identity().unwrap() == first);
        drop(restored);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn enrollment_restart_rotates_only_the_persisted_request_nonce() {
        let directory =
            std::env::temp_dir().join(format!("resonance-enrollment-retry-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let identity_key = b"enrollment restart identity key";
        let store = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        let original = store.device_identity().unwrap();
        let restored = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        assert!(restored.device_identity().unwrap() == original);

        let restarted = restored.restart_device_enrollment().unwrap();
        assert_eq!(restarted.id, original.id);
        assert_eq!(restarted.secret, original.secret);
        assert_eq!(restarted.signing_private_key, original.signing_private_key);
        assert_eq!(
            restarted.encryption_private_key,
            original.encryption_private_key
        );
        assert_ne!(
            restarted.enrollment_request_id,
            original.enrollment_request_id
        );
        assert_ne!(restarted.enrollment_nonce, original.enrollment_nonce);
        drop(restored);
        drop(store);

        let after_restart = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        assert!(after_restart.device_identity().unwrap() == restarted);
        drop(after_restart);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn history_import_never_replaces_existing_mls_state() {
        let store = LocalChatStore::in_memory();
        store.save_mls_storage_snapshot(vec![1, 2, 3]).unwrap();
        let snapshot = HistorySnapshot {
            version: 1,
            account_public_key: "a".repeat(64),
            source_device_id: "1".repeat(32),
            target_device_id: "2".repeat(32),
            conversations: Vec::new(),
            messages: Vec::new(),
            mls_storage: vec![4, 5, 6],
            attachments: Vec::new(),
            unavailable_attachment_ids: Vec::new(),
        };
        assert!(
            store
                .import_history_snapshot(snapshot, &"a".repeat(64), &"2".repeat(32))
                .is_err()
        );
        assert_eq!(store.mls_storage_snapshot().unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn encrypted_attachment_chunks_resume_and_finalize_without_server_storage() {
        let directory =
            std::env::temp_dir().join(format!("resonance-attachment-test-{}", new_id().unwrap()));
        let source = LocalChatStore::open_at(directory.join("source.json"), b"source key").unwrap();
        let destination =
            LocalChatStore::open_at(directory.join("destination.json"), b"destination key")
                .unwrap();
        let attachment_id = "0123456789abcdef0123456789abcdef";
        let plaintext = vec![42; 80];
        let (key, nonce, ciphertext) =
            crate::services::attachment::encrypt(attachment_id, &plaintext).unwrap();
        let metadata = crate::services::attachment::AttachmentMetadata {
            attachment_id: attachment_id.into(),
            file_name: "test.bin".into(),
            content_type: "application/octet-stream".into(),
            size: plaintext.len(),
            kind: crate::services::attachment::AttachmentKind::File,
            key,
            nonce,
            binding: None,
        };
        source
            .save_attachment_ciphertext(attachment_id, &ciphertext)
            .unwrap();

        let (size, first_chunk) = source
            .attachment_ciphertext_chunk(attachment_id, 0, 32)
            .unwrap();
        destination
            .append_attachment_download_chunk(attachment_id, 0, size, &first_chunk)
            .unwrap();
        destination
            .append_attachment_download_chunk(attachment_id, 0, size, &first_chunk)
            .unwrap();
        let mut conflicting_chunk = first_chunk.clone();
        conflicting_chunk[0] ^= 0xff;
        assert!(
            destination
                .append_attachment_download_chunk(attachment_id, 0, size, &conflicting_chunk)
                .is_err()
        );
        assert_eq!(
            destination
                .attachment_download_offset(attachment_id)
                .unwrap(),
            32
        );
        let (resumed_size, second_chunk) = source
            .attachment_ciphertext_chunk(attachment_id, 32, 64)
            .unwrap();
        assert_eq!(size, resumed_size);
        destination
            .append_attachment_download_chunk(attachment_id, 32, size, &second_chunk)
            .unwrap();
        destination.finish_attachment_download(&metadata).unwrap();
        assert_eq!(
            destination
                .read_attachment_ciphertext(attachment_id)
                .unwrap(),
            ciphertext
        );

        drop(source);
        drop(destination);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn unauthenticated_complete_attachment_is_removed_not_finalized() {
        let directory =
            std::env::temp_dir().join(format!("resonance-attachment-tamper-{}", new_id().unwrap()));
        let store =
            LocalChatStore::open_at(directory.join("local.json"), b"tamper test identity key")
                .unwrap();
        let attachment_id = "0123456789abcdef0123456789abcdef";
        let plaintext = b"authenticated contents";
        let (key, nonce, mut ciphertext) =
            crate::services::attachment::encrypt(attachment_id, plaintext).unwrap();
        let metadata = crate::services::attachment::AttachmentMetadata {
            attachment_id: attachment_id.into(),
            file_name: "test.bin".into(),
            content_type: "application/octet-stream".into(),
            size: plaintext.len(),
            kind: crate::services::attachment::AttachmentKind::File,
            key,
            nonce,
            binding: None,
        };
        ciphertext[0] ^= 0x80;
        store
            .append_attachment_download_chunk(
                attachment_id,
                0,
                ciphertext.len() as u64,
                &ciphertext,
            )
            .unwrap();

        assert!(store.finish_attachment_download(&metadata).is_err());
        assert_eq!(store.attachment_download_offset(attachment_id).unwrap(), 0);
        assert!(!store.has_attachment_ciphertext(attachment_id).unwrap());

        drop(store);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn deleting_an_attachment_message_removes_its_local_transfer_data() {
        let directory =
            std::env::temp_dir().join(format!("resonance-attachment-delete-{}", new_id().unwrap()));
        let store =
            LocalChatStore::open_at(directory.join("local.json"), b"delete test identity key")
                .unwrap();
        let owner = User::new(&"1".repeat(64), "owner", "Owner", "O", 1, "Online");
        let first = User::new(&"2".repeat(64), "first", "First", "F", 2, "Online");
        let second = User::new(&"3".repeat(64), "second", "Second", "S", 3, "Online");
        let group_id = "0123456789abcdef0123456789abcdef";
        let members = vec![owner.clone(), first, second];
        store.create_group(group_id, "Files", &members).unwrap();
        let attachment_id = "fedcba9876543210fedcba9876543210";
        let (key, nonce, ciphertext) =
            crate::services::attachment::encrypt(attachment_id, b"file").unwrap();
        let mut message = Message::new(
            "message-id",
            group_id,
            &owner.id,
            &owner.name,
            "",
            "1",
            true,
        );
        message.attachments = vec![crate::services::attachment::AttachmentMetadata {
            attachment_id: attachment_id.into(),
            file_name: "file.txt".into(),
            content_type: "text/plain".into(),
            size: 4,
            kind: crate::services::attachment::AttachmentKind::File,
            key,
            nonce,
            binding: None,
        }];
        store
            .add_group_message(message, group_id, "Files", &members)
            .unwrap();
        store
            .save_attachment_ciphertext(attachment_id, &ciphertext)
            .unwrap();

        store.delete_message("message-id").unwrap();
        assert!(!store.has_attachment_ciphertext(attachment_id).unwrap());
        let deleted = store.messages().unwrap().remove(0);
        assert!(deleted.deleted);
        assert_eq!(deleted.attachments().count(), 0);

        drop(store);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn mls_welcome_retry_state_is_persisted_per_recipient() {
        let directory =
            std::env::temp_dir().join(format!("resonance-mls-welcome-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let welcome = "a1b2c3";
        let store = LocalChatStore::open_at(path.clone(), b"welcome state identity key").unwrap();
        let record = store
            .save_mls_welcome("0123456789abcdef0123456789abcdef", welcome)
            .unwrap();
        assert_eq!(
            store
                .save_mls_welcome("0123456789abcdef0123456789abcdef", welcome)
                .unwrap()
                .message_id,
            record.message_id
        );
        store
            .mark_mls_welcome_queued("0123456789abcdef0123456789abcdef", "recipient-public-key")
            .unwrap();
        drop(store);

        let restored =
            LocalChatStore::open_at(path.clone(), b"welcome state identity key").unwrap();
        let restored_record = restored
            .mls_welcome("0123456789abcdef0123456789abcdef")
            .unwrap()
            .unwrap();
        assert_eq!(restored_record.message_id, record.message_id);
        assert_eq!(restored_record.welcome, welcome);
        assert_eq!(
            restored_record.queued_recipients,
            vec!["recipient-public-key"]
        );
        drop(restored);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn pending_membership_change_survives_restart_and_duplicate_events_are_idempotent() {
        let directory =
            std::env::temp_dir().join(format!("resonance-group-change-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let identity_key = b"group membership persistence key";
        let owner = User::new(&"1".repeat(64), "owner", "Owner", "O", 1, "Online");
        let member = User::new(&"2".repeat(64), "member", "Member", "M", 2, "Online");
        let other = User::new(&"3".repeat(64), "other", "Other", "T", 3, "Online");
        let added = User::new(&"4".repeat(64), "added", "Added", "A", 4, "Online");
        let group_id = "0123456789abcdef0123456789abcdef";
        let store = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        store
            .create_group(
                group_id,
                "Project",
                &[owner.clone(), member.clone(), other.clone()],
            )
            .unwrap();
        let deliveries = [member.id.as_str(), other.id.as_str(), added.id.as_str()]
            .into_iter()
            .map(|recipient| RelayDelivery {
                recipient_public_key: recipient.to_string(),
                envelope: crate::services::relay::RelayEnvelope {
                    message_id: new_id().unwrap(),
                    sender_id: owner.id.clone(),
                    recipient_id: recipient.to_string(),
                    group_id: Some(group_id.to_string()),
                    sent_at: "1".into(),
                    ephemeral_public_key: String::new(),
                    nonce: String::new(),
                    ciphertext: String::new(),
                    signature: String::new(),
                },
            })
            .collect();
        let change = PendingGroupMembershipChange {
            group_id: group_id.to_string(),
            operation_id: new_id().unwrap(),
            expected_version: 1,
            members: vec![owner.clone(), member.clone(), other.clone(), added.clone()],
            deliveries,
        };
        let operation_id = change.operation_id.clone();
        store
            .save_pending_group_change(change, vec![1, 2, 3])
            .unwrap();
        drop(store);

        let restored = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        let pending = restored.pending_group_change(group_id).unwrap().unwrap();
        assert_eq!(pending.operation_id, operation_id);
        assert_eq!(pending.deliveries.len(), 3);
        assert_eq!(restored.mls_storage_snapshot().unwrap(), vec![1, 2, 3]);
        let event_store = LocalChatStore::in_memory();
        event_store
            .create_group(
                group_id,
                "Project",
                &[owner.clone(), member.clone(), other.clone()],
            )
            .unwrap();
        let actual_member_ids = vec![
            owner.id.clone(),
            member.id.clone(),
            other.id.clone(),
            added.id.clone(),
        ];
        assert!(
            event_store
                .apply_remote_group_change(
                    group_id,
                    3,
                    vec![owner.clone(), member.clone(), other.clone(), added.clone()],
                    &actual_member_ids,
                    &owner.id,
                    &[],
                    vec![4],
                )
                .is_err()
        );
        assert!(
            event_store
                .apply_remote_group_change(
                    group_id,
                    2,
                    vec![owner.clone(), member.clone(), other.clone(), added.clone()],
                    &actual_member_ids,
                    &owner.id,
                    std::slice::from_ref(&member.id),
                    vec![4],
                )
                .unwrap()
        );
        assert!(
            event_store
                .group_has_credential_change(group_id, &member.id)
                .unwrap()
        );
        assert!(
            event_store
                .apply_remote_group_change(
                    group_id,
                    3,
                    vec![owner.clone(), member.clone(), other.clone(), added.clone()],
                    &actual_member_ids,
                    &owner.id,
                    &["f".repeat(64)],
                    vec![5],
                )
                .is_err()
        );
        assert!(
            !event_store
                .apply_remote_group_change(
                    group_id,
                    2,
                    vec![owner, member, other, added],
                    &actual_member_ids,
                    &"1".repeat(64),
                    &[],
                    vec![5],
                )
                .unwrap()
        );
        assert_eq!(
            event_store
                .conversations()
                .unwrap()
                .first()
                .unwrap()
                .membership_version,
            2
        );
        drop(restored);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn group_epoch_delivery_barrier_waits_for_every_recipient_acknowledgement() {
        let store = LocalChatStore::in_memory();
        let owner = User::new(&"1".repeat(64), "owner", "Owner", "O", 1, "Online");
        let first = User::new(&"2".repeat(64), "first", "First", "F", 2, "Online");
        let second = User::new(&"3".repeat(64), "second", "Second", "S", 3, "Online");
        let added = User::new(&"4".repeat(64), "added", "Added", "A", 4, "Online");
        let group_id = "0123456789abcdef0123456789abcdef";
        store
            .create_group(
                group_id,
                "Project",
                &[owner.clone(), first.clone(), second.clone()],
            )
            .unwrap();
        let deliveries = [&first, &second, &added]
            .iter()
            .map(|recipient| RelayDelivery {
                recipient_public_key: recipient.id.clone(),
                envelope: crate::services::relay::RelayEnvelope {
                    message_id: new_id().unwrap(),
                    sender_id: owner.id.clone(),
                    recipient_id: recipient.id.clone(),
                    group_id: Some(group_id.to_string()),
                    sent_at: "1".into(),
                    ephemeral_public_key: String::new(),
                    nonce: String::new(),
                    ciphertext: String::new(),
                    signature: String::new(),
                },
            })
            .collect::<Vec<_>>();
        let delivery_ids = deliveries
            .iter()
            .map(|delivery| delivery.envelope.message_id.clone())
            .collect::<Vec<_>>();
        store
            .save_pending_group_change(
                PendingGroupMembershipChange {
                    group_id: group_id.to_string(),
                    operation_id: new_id().unwrap(),
                    expected_version: 1,
                    members: vec![owner, first, second, added],
                    deliveries,
                },
                vec![1],
            )
            .unwrap();
        store
            .complete_pending_group_change(
                group_id,
                &store
                    .pending_group_change(group_id)
                    .unwrap()
                    .unwrap()
                    .operation_id,
                2,
                &[
                    "1".repeat(64),
                    "2".repeat(64),
                    "3".repeat(64),
                    "4".repeat(64),
                ],
                vec![2],
            )
            .unwrap();
        assert!(store.group_commit_delivery_pending(group_id).unwrap());
        store
            .acknowledge_group_commit_deliveries(&delivery_ids[..2])
            .unwrap();
        assert!(store.group_commit_delivery_pending(group_id).unwrap());
        store
            .acknowledge_group_commit_deliveries(&delivery_ids[2..])
            .unwrap();
        assert!(!store.group_commit_delivery_pending(group_id).unwrap());
    }

    #[test]
    fn group_conversations_and_messages_are_saved_and_reloaded() {
        let directory =
            std::env::temp_dir().join(format!("resonance-group-test-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let members = vec![
            User::new("creator", "creator", "Creator", "C", 0x123456, "Offline"),
            User::new("alice", "alice", "Alice", "A", 0x123456, "Offline"),
            User::new("bob", "bob", "Bob", "B", 0x123456, "Offline"),
        ];
        let store = LocalChatStore::open_at(path.clone(), b"group identity key").unwrap();
        let conversation = store
            .create_group("0123456789abcdef0123456789abcdef", "Project", &members)
            .unwrap();
        store
            .add_group_message(
                Message::new(
                    "group-message",
                    &conversation.id,
                    "creator",
                    "Creator",
                    "hello group",
                    "10",
                    true,
                ),
                &conversation.id,
                "Project",
                &members,
            )
            .unwrap();
        drop(store);

        let restored = LocalChatStore::open_at(path.clone(), b"group identity key").unwrap();
        let conversation = restored.conversations().unwrap().remove(0);
        assert!(conversation.is_group());
        assert_eq!(conversation.members.len(), 3);
        assert_eq!(conversation.name, "Project");
        assert_eq!(
            restored.messages().unwrap()[0].conversation_id,
            conversation.id
        );
        restored.close_conversation(&conversation.id).unwrap();
        let reopened = restored
            .create_group(&conversation.id, &conversation.name, &conversation.members)
            .unwrap();
        assert!(!reopened.is_closed);
        drop(restored);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn friend_sync_reports_new_accounts_once_and_persists_the_baseline() {
        let directory =
            std::env::temp_dir().join(format!("resonance-friend-sync-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let store = LocalChatStore::open_at(path.clone(), b"friend sync identity key").unwrap();
        let alice = User::new(&"a".repeat(64), "alice", "Alice", "A", 0x123456, "Offline");
        let bob = User::new(&"b".repeat(64), "bob", "Bob", "B", 0x123456, "Offline");

        assert_eq!(
            store.sync_friends(std::slice::from_ref(&alice)).unwrap(),
            vec![alice.clone()]
        );
        drop(store);

        let restored = LocalChatStore::open_at(path.clone(), b"friend sync identity key").unwrap();
        assert!(
            restored
                .sync_friends(std::slice::from_ref(&alice))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            restored.sync_friends(&[alice, bob.clone()]).unwrap(),
            vec![bob]
        );
        drop(restored);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn identity_verification_persists_and_is_bound_to_the_public_key() {
        let directory =
            std::env::temp_dir().join(format!("resonance-identity-trust-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let identity_key = b"identity verification persistence key";
        let alice = User::new(&"a".repeat(64), "alice", "Alice", "A", 0x123456, "Offline");
        let store = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        store.sync_friends(std::slice::from_ref(&alice)).unwrap();
        assert_eq!(
            store.contact_identity(&alice).unwrap().status,
            IdentityTrustStatus::Unverified
        );
        let fingerprint = crate::services::identity_verification::fingerprint(&alice.id).unwrap();
        assert!(store.verify_contact_identity(&alice, &fingerprint).is_ok());
        drop(store);

        let restored = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        let trust = restored.contact_identity(&alice).unwrap();
        assert_eq!(trust.status, IdentityTrustStatus::Verified);
        assert_eq!(trust.trusted_public_key.as_deref(), Some(alice.id.as_str()));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn live_acceptance_verifies_only_the_current_friend_key() {
        let store = LocalChatStore::in_memory();
        let alice = User::new(&"a".repeat(64), "alice", "Alice", "A", 0x123456, "Offline");
        store.sync_friends(std::slice::from_ref(&alice)).unwrap();

        assert!(
            store
                .verify_contact_identity_after_live_acceptance(&alice)
                .is_ok()
        );
        let trust = store.contact_identity(&alice).unwrap();
        assert_eq!(trust.status, IdentityTrustStatus::Verified);
        assert_eq!(trust.trusted_public_key.as_deref(), Some(alice.id.as_str()));

        let changed_key = User::new(&"b".repeat(64), "alice", "Alice", "A", 0x123456, "Offline");
        assert!(
            store
                .verify_contact_identity_after_live_acceptance(&changed_key)
                .is_err()
        );
        assert_eq!(
            store
                .contact_identity(&alice)
                .unwrap()
                .trusted_public_key
                .as_deref(),
            Some(alice.id.as_str())
        );
    }

    #[test]
    fn both_people_can_independently_verify_each_others_exact_public_key() {
        let directory =
            std::env::temp_dir().join(format!("resonance-mutual-identity-{}", new_id().unwrap()));
        let alice_store =
            LocalChatStore::open_at(directory.join("alice.json"), b"alice local identity").unwrap();
        let bob_store =
            LocalChatStore::open_at(directory.join("bob.json"), b"bob local identity").unwrap();
        let alice = User::new(&"a".repeat(64), "alice", "Alice", "A", 0x123456, "Offline");
        let bob = User::new(&"b".repeat(64), "bob", "Bob", "B", 0x123456, "Offline");
        alice_store
            .sync_friends(std::slice::from_ref(&bob))
            .unwrap();
        bob_store
            .sync_friends(std::slice::from_ref(&alice))
            .unwrap();

        alice_store
            .verify_contact_identity(
                &bob,
                &crate::services::identity_verification::fingerprint(&bob.id).unwrap(),
            )
            .unwrap();
        bob_store
            .verify_contact_identity(
                &alice,
                &crate::services::identity_verification::qr_payload(&alice.id).unwrap(),
            )
            .unwrap();

        assert_eq!(
            alice_store.contact_identity(&bob).unwrap().status,
            IdentityTrustStatus::Verified
        );
        assert_eq!(
            bob_store.contact_identity(&alice).unwrap().status,
            IdentityTrustStatus::Verified
        );
        drop(alice_store);
        drop(bob_store);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn changed_keys_are_blocked_until_explicitly_reverified_and_revocation_blocks_again() {
        let directory =
            std::env::temp_dir().join(format!("resonance-key-change-{}", new_id().unwrap()));
        let store = LocalChatStore::open_at(directory.join("local.json"), b"key change protection")
            .unwrap();
        let original = User::new(&"a".repeat(64), "alice", "Alice", "A", 0x123456, "Offline");
        store.sync_friends(std::slice::from_ref(&original)).unwrap();
        store
            .verify_contact_identity(
                &original,
                &crate::services::identity_verification::fingerprint(&original.id).unwrap(),
            )
            .unwrap();

        let replacement = User::new(&"b".repeat(64), "alice", "Alice", "A", 0x123456, "Offline");
        store
            .sync_friends(std::slice::from_ref(&replacement))
            .unwrap();
        let changed = store.contact_identity(&replacement).unwrap();
        assert_eq!(changed.status, IdentityTrustStatus::Changed);
        assert_eq!(
            changed.trusted_public_key.as_deref(),
            Some(original.id.as_str())
        );
        assert!(store.ensure_identity_not_changed(&replacement).is_err());
        assert!(store.ensure_identity_verified(&replacement).is_err());
        assert!(
            store
                .verify_contact_identity(&replacement, &original.id)
                .is_err()
        );

        store
            .verify_contact_identity(
                &replacement,
                &crate::services::identity_verification::fingerprint(&replacement.id).unwrap(),
            )
            .unwrap();
        let verified = store.contact_identity(&replacement).unwrap();
        assert_eq!(verified.status, IdentityTrustStatus::Verified);
        assert_eq!(verified.previous_public_keys, vec![original.id.clone()]);
        store.ensure_identity_not_changed(&replacement).unwrap();
        store.ensure_identity_verified(&replacement).unwrap();
        store.revoke_contact_verification(&replacement).unwrap();
        assert_eq!(
            store.contact_identity(&replacement).unwrap().status,
            IdentityTrustStatus::Revoked
        );
        assert!(store.ensure_identity_not_changed(&replacement).is_err());
        drop(store);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn new_accounts_remain_unverified_without_replacing_existing_trust() {
        let directory =
            std::env::temp_dir().join(format!("resonance-new-device-{}", new_id().unwrap()));
        let store = LocalChatStore::open_at(directory.join("local.json"), b"account identity list")
            .unwrap();
        let alice = User::new(&"a".repeat(64), "alice", "Alice", "A", 0x123456, "Offline");
        let device_account = User::new(
            &"c".repeat(64),
            "alice-device",
            "Alice's device",
            "AD",
            0x123456,
            "Offline",
        );
        store.sync_friends(std::slice::from_ref(&alice)).unwrap();
        store
            .verify_contact_identity(
                &alice,
                &crate::services::identity_verification::fingerprint(&alice.id).unwrap(),
            )
            .unwrap();
        store
            .sync_friends(&[alice.clone(), device_account.clone()])
            .unwrap();
        assert_eq!(
            store.contact_identity(&alice).unwrap().status,
            IdentityTrustStatus::Verified
        );
        assert_eq!(
            store.contact_identity(&device_account).unwrap().status,
            IdentityTrustStatus::Unverified
        );
        drop(store);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn inconsistent_friend_identity_responses_are_rejected_without_overwriting_trust() {
        let directory = std::env::temp_dir().join(format!(
            "resonance-inconsistent-friends-{}",
            new_id().unwrap()
        ));
        let store =
            LocalChatStore::open_at(directory.join("local.json"), b"inconsistent identity list")
                .unwrap();
        let alice = User::new(&"a".repeat(64), "alice", "Alice", "A", 0x123456, "Offline");
        let spoofed = User::new(
            &"b".repeat(64),
            "ALICE",
            "Different",
            "D",
            0x123456,
            "Offline",
        );
        store.sync_friends(std::slice::from_ref(&alice)).unwrap();
        assert!(store.sync_friends(&[alice.clone(), spoofed]).is_err());
        assert_eq!(
            store.contact_identity(&alice).unwrap().observed_public_key,
            alice.id
        );
        drop(store);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn encrypted_chat_history_requires_its_identity_key() {
        let directory =
            std::env::temp_dir().join(format!("resonance-chat-key-test-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let store = LocalChatStore::open_at(path.clone(), b"first account key").unwrap();
        let peer = User::new("peer-id", "peer", "Peer", "P", 0x123456, "Online");
        store.conversation_for(&peer).unwrap();
        drop(store);

        assert!(LocalChatStore::open_at(path.clone(), b"another account key").is_err());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn legacy_plaintext_history_is_migrated_to_encrypted_storage() {
        let directory =
            std::env::temp_dir().join(format!("resonance-chat-migration-{}", new_id().unwrap()));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("local.json");
        fs::write(&path, serde_json::to_vec(&ChatData::default()).unwrap()).unwrap();

        let _store = LocalChatStore::open_at(path.clone(), b"legacy account key").unwrap();

        let on_disk = fs::read(&path).unwrap();
        assert!(on_disk.starts_with(FILE_MAGIC));
        assert!(!path.with_extension("bak").exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn interrupted_chat_replacement_recovers_the_previous_device_copy() {
        let directory =
            std::env::temp_dir().join(format!("resonance-chat-recovery-{}", new_id().unwrap()));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("local.json");
        let backup = path.with_extension("bak");
        fs::write(&backup, serde_json::to_vec(&ChatData::default()).unwrap()).unwrap();

        let store = LocalChatStore::open_at(path.clone(), b"recovery account key").unwrap();

        assert!(path.exists());
        assert!(store.messages().unwrap().is_empty());
        drop(store);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn recent_conversations_are_descending_and_closed_chats_reopen_from_a_friend() {
        let store = LocalChatStore::in_memory();
        let older = User::new("older", "older", "Older", "O", 0x123456, "Offline");
        let newer = User::new("newer", "newer", "Newer", "N", 0x123456, "Offline");
        let older_conversation = store.conversation_for(&older).unwrap();
        let newer_conversation = store.conversation_for(&newer).unwrap();
        store
            .add_message(
                Message::new(
                    "old-message",
                    &older_conversation.id,
                    "me",
                    "Me",
                    "old",
                    "100",
                    true,
                ),
                &older,
            )
            .unwrap();
        store
            .add_message(
                Message::new(
                    "new-message",
                    &newer_conversation.id,
                    "me",
                    "Me",
                    "new",
                    "200",
                    true,
                ),
                &newer,
            )
            .unwrap();

        assert_eq!(store.conversations().unwrap()[0].id, newer_conversation.id);
        store.close_conversation(&newer_conversation.id).unwrap();
        assert!(store.conversations().unwrap()[0].is_closed);
        assert!(!store.conversation_for(&newer).unwrap().is_closed);
    }

    #[test]
    fn message_deletion_is_indicated_and_receipt_times_are_retained() {
        let store = LocalChatStore::in_memory();
        let peer = User::new("peer-id", "peer", "Peer", "P", 0x123456, "Online");
        let conversation = store.conversation_for(&peer).unwrap();
        store
            .add_message(
                Message::new(
                    "message-id",
                    &conversation.id,
                    "me",
                    "Me",
                    "hello",
                    "100",
                    true,
                ),
                &peer,
            )
            .unwrap();
        store
            .update_receipt("message-id", Some("200".into()), Some("300".into()))
            .unwrap();
        store.delete_message("message-id").unwrap();

        let message = store.messages().unwrap().remove(0);
        assert!(message.deleted);
        assert!(message.body.is_empty());
        assert_eq!(message.sent_at, "100");
        assert_eq!(message.delivered_at.as_deref(), Some("200"));
        assert_eq!(message.read_at.as_deref(), Some("300"));
    }

    #[test]
    fn unchanged_receipt_does_not_rewrite_chat_history() {
        let directory =
            std::env::temp_dir().join(format!("resonance-receipt-noop-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let identity_key = b"receipt identity key";
        let store = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        let peer = User::new("peer-id", "peer", "Peer", "P", 0x123456, "Online");
        let conversation = store.conversation_for(&peer).unwrap();
        store
            .add_message(
                Message::new(
                    "message-id",
                    &conversation.id,
                    "me",
                    "Me",
                    "hello",
                    "100",
                    true,
                ),
                &peer,
            )
            .unwrap();
        store
            .update_receipt("message-id", Some("200".into()), Some("300".into()))
            .unwrap();
        let before = fs::read(&path).unwrap();

        store
            .update_receipt("message-id", Some("200".into()), Some("300".into()))
            .unwrap();

        assert_eq!(fs::read(&path).unwrap(), before);
        drop(store);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn queued_message_state_survives_restart_and_duplicate_delivery_is_idempotent() {
        let directory =
            std::env::temp_dir().join(format!("resonance-queued-message-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let identity_key = b"queued message identity key";
        let peer = User::new("peer-id", "peer", "Peer", "P", 0x123456, "Online");
        let store = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        let conversation = store.conversation_for(&peer).unwrap();
        let message = Message::new(
            "message-id",
            &conversation.id,
            "me",
            "Me",
            "queued",
            "100",
            true,
        );
        store.add_message(message.clone(), &peer).unwrap();
        store.set_delivery_state(&message.id, "relayed").unwrap();
        let queued_at = store.messages().unwrap()[0].last_queued_at.clone();
        drop(store);

        let restored = LocalChatStore::open_at(path, identity_key).unwrap();
        restored.add_message(message, &peer).unwrap();
        let messages = restored.messages().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].delivery_state, "relayed");
        assert_eq!(messages[0].last_queued_at, queued_at);
        drop(restored);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn repeated_message_processing_keeps_a_single_resolvable_identity() {
        let directory =
            std::env::temp_dir().join(format!("resonance-message-index-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let identity_key = b"message index identity key";
        let peer = User::new("peer-id", "peer", "Peer", "P", 0x123456, "Online");
        let store = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        let conversation = store.conversation_for(&peer).unwrap();

        for sequence in 0..1_000u64 {
            let mut message = Message::new(
                &format!("message-{sequence:04}"),
                &conversation.id,
                "me",
                "Me",
                &format!("body-{sequence}"),
                &sequence.to_string(),
                true,
            );
            message.queue_sequence = Some(sequence);
            store.add_message(message.clone(), &peer).unwrap();
            store.add_message(message, &peer).unwrap();
        }

        assert_eq!(store.messages().unwrap().len(), 1_000);
        for sequence in (0..1_000u64).step_by(137) {
            let id = format!("message-{sequence:04}");
            let message = store.get_message(&id).unwrap();
            assert_eq!(message.queue_sequence, Some(sequence));
        }
        assert!(store.get_message("missing-message").is_err());
        assert!(store.set_message_queue_sequence("missing-message", 99).is_err());
        drop(store);

        let restored = LocalChatStore::open_at(path.clone(), identity_key).unwrap();
        assert_eq!(restored.messages().unwrap().len(), 1_000);
        assert_eq!(
            restored
                .get_message("message-0999")
                .unwrap()
                .queue_sequence,
            Some(999)
        );
        drop(restored);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn deleted_local_data_cannot_be_written_back() {
        let directory =
            std::env::temp_dir().join(format!("resonance-delete-test-{}", new_id().unwrap()));
        let path = directory.join("local.json");
        let store = LocalChatStore::open_at(path, b"delete identity key").unwrap();
        store.save_mls_storage_snapshot(vec![1, 2, 3]).unwrap();
        store.mark_data_deleted();

        assert!(store.messages().unwrap().is_empty());
        assert!(store.save_mls_storage_snapshot(vec![4, 5, 6]).is_err());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn editing_a_message_updates_its_local_conversation_preview() {
        let store = LocalChatStore::in_memory();
        let peer = User::new("peer-id", "peer", "Peer", "P", 0x123456, "Online");
        let conversation = store.conversation_for(&peer).unwrap();
        store
            .add_message(
                Message::new(
                    "message-id",
                    &conversation.id,
                    "me",
                    "Me",
                    "before edit",
                    "100",
                    true,
                ),
                &peer,
            )
            .unwrap();

        store.edit_message("message-id", "after edit").unwrap();

        assert_eq!(store.messages().unwrap()[0].body, "after edit");
        assert_eq!(store.conversations().unwrap()[0].preview, "after edit");
    }
