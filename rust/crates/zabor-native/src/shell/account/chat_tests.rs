use super::chat::*;
use crate::chat::ChatEngine;
use crate::chat_crypto::ChatIdentity;
use crate::chat_store::{ChatMessage, ChatStore, EPOCH_TEST_MS};
use serde_json::json;
use std::path::Path;

fn engine(owner: &str, peer: &str) -> ChatEngine {
    let mut engine = ChatEngine::new(
        owner.into(),
        ChatIdentity::generate(),
        ChatStore::open(Path::new(":memory:")).unwrap(),
    );
    engine.set_friends([peer.into()]);
    engine
}

fn message(id: &str) -> ChatMessage {
    ChatMessage {
        id: id.into(),
        owner_id: "owner".into(),
        conversation_id: "peer".into(),
        sender_id: "owner".into(),
        target_id: "peer".into(),
        kind: "text".into(),
        text: "fixture".into(),
        created_at: EPOCH_TEST_MS * 3,
        sequence: 1,
        delivery: "pending".into(),
        file: None,
    }
}

#[test]
fn chat_actions_reject_arbitrary_storage_and_file_authority_and_preserve_session_scope() {
    for value in [
        json!({"kind":"save-message","message":{}}),
        json!({"kind":"send-text","peer":"peer","text":"fixture","delivery":"read"}),
        json!({"kind":"delete","peer":"peer","id":"message","path":"native-cache:message"}),
    ] {
        assert!(serde_json::from_value::<ChatAction>(value).is_err());
    }
    assert!(!ChatAction::SendText {
        peer: "peer".into(),
        text: "😀".repeat(2001)
    }
    .valid());
    assert!(!ChatAction::Read {
        peer: "peer\0".into()
    }
    .valid());
    assert!(ChatAction::SendText {
        peer: "peer".into(),
        text: "😀".repeat(2000)
    }
    .valid());
    assert_eq!(
        super::Operation::Chat(ChatAction::Ready {}).scope(),
        crate::critical_intents::IntentScope::Session
    );
}

#[test]
fn local_text_completion_preserves_original_pending_delivery_without_peer_ack() {
    let mut original = engine("owner", "peer");
    let now = EPOCH_TEST_MS * 3;
    let (result, packets) = ChatAction::SendText {
        peer: "peer".into(),
        text: " fixture ".into(),
    }
    .execute(&mut original, "owner", now)
    .unwrap();
    let ChatResult::View(view) = result else {
        panic!("missing original view");
    };
    assert!(view.valid());
    assert_eq!(view.messages[0].text, "fixture");
    assert_eq!(view.messages[0].delivery, "pending");
    assert!(!view.connected);
    assert_eq!(packets.len(), 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&packets[0].payload).unwrap()["type"],
        "key"
    );
    assert_eq!(original.messages("peer", now).unwrap().len(), 1);
    assert!(ChatAction::SendText {
        peer: "stranger".into(),
        text: "rejected".into()
    }
    .execute(&mut original, "owner", now)
    .is_err());
    assert!(ChatAction::Read {
        peer: "peer".into()
    }
    .execute(&mut original, "replacement", now)
    .is_err());
    assert_eq!(original.messages("peer", now).unwrap().len(), 1);
}

#[test]
fn original_crypto_exchange_delivered_and_read_results_are_not_synthesized_by_projection() {
    let now = EPOCH_TEST_MS * 3;
    let mut alice = engine("owner", "peer");
    let mut bob = engine("peer", "owner");
    let (_, initial) = ChatAction::SendText {
        peer: "peer".into(),
        text: "fixture".into(),
    }
    .execute(&mut alice, "owner", now)
    .unwrap();
    let mut queue: std::collections::VecDeque<_> =
        initial.into_iter().map(|packet| (true, packet)).collect();
    let mut count = 0;
    while let Some((sender, packet)) = queue.pop_front() {
        count += 1;
        assert!(count < 32);
        let replies = if sender {
            bob.receive("owner", &packet.payload, now).unwrap()
        } else {
            alice.receive("peer", &packet.payload, now).unwrap()
        };
        queue.extend(replies.into_iter().map(|packet| (!sender, packet)));
    }
    assert_eq!(
        alice.messages("peer", now).unwrap()[0].delivery,
        "delivered"
    );
    let (_, read) = ChatAction::MarkRead {
        peer: "owner".into(),
    }
    .execute(&mut bob, "peer", now)
    .unwrap();
    for packet in read {
        alice.receive("peer", &packet.payload, now).unwrap();
    }
    let (result, _) = ChatAction::Read {
        peer: "peer".into(),
    }
    .execute(&mut alice, "owner", now)
    .unwrap();
    let ChatResult::View(view) = result else {
        panic!("missing view");
    };
    assert_eq!(view.messages[0].delivery, "read");
    assert!(!view.connected);
}

#[test]
fn projection_never_exports_native_paths_or_unallowlisted_metadata() {
    let mut file = message("file-id");
    file.kind = "file".into();
    file.text.clear();
    file.file = Some(
        json!({"name":"fixture.bin","size":7,"sha256":"a".repeat(64),"storedName":"abcd.bin","savedPath":"C:\\private\\fixture.bin","sourceAvailable":true,"transferState":"available","progress":1.0,"nativeSecret":"not-exported"}),
    );
    let view = ChatView::from_messages("owner", "peer", vec![file]).unwrap();
    assert!(view.valid());
    let json = serde_json::to_string(&view).unwrap();
    assert!(json.contains("native-cache:file-id"));
    assert!(json.contains("native-saved:file-id"));
    assert!(!json.contains("private"));
    assert!(!json.contains("nativeSecret"));
    let mut forged = view;
    forged.messages[0].file.as_mut().unwrap().saved_path = Some("C:\\private\\fixture.bin".into());
    assert!(!forged.valid());
}

#[test]
fn projection_rejects_cross_owner_duplicates_invalid_integers_and_byte_overflow() {
    let original = message("id");
    assert!(
        ChatView::from_messages("owner", "peer", vec![original.clone(), original.clone()]).is_err()
    );
    let mut foreign = original.clone();
    foreign.owner_id = "other".into();
    assert!(ChatView::from_messages("owner", "peer", vec![foreign]).is_err());
    let mut unsafe_integer = original.clone();
    unsafe_integer.sequence = i64::MAX;
    assert!(ChatView::from_messages("owner", "peer", vec![unsafe_integer]).is_err());
    let large = (0..MAX_MESSAGES)
        .map(|index| {
            let mut item = original.clone();
            item.id = format!("id-{index}");
            item.text = "\u{1}".repeat(4000);
            item
        })
        .collect();
    assert!(ChatView::from_messages("owner", "peer", large).is_err());
}

#[test]
fn bounded_original_sqlite_returns_newest_window_and_persists_history() {
    let store = ChatStore::open(Path::new(":memory:")).unwrap();
    let now = EPOCH_TEST_MS * 3;
    for index in 0..3 {
        store.save(&message(&format!("id-{index}")), now).unwrap();
    }
    let newest = store.conversation_bounded("owner", "peer", now, 2).unwrap();
    assert_eq!(newest.len(), 2);
    assert_eq!(newest[0].id, "id-1");
    assert_eq!(newest[1].id, "id-2");
    assert_eq!(
        store
            .conversation_bounded("owner", "peer", now, 3)
            .unwrap()
            .len(),
        3
    );
    assert!(store.conversation_bounded("owner", "peer", now, 0).is_err());
    assert!(store
        .conversation_bounded("owner", "peer", now, 4097)
        .is_err());
    assert_eq!(
        store
            .conversation_bounded("owner", "peer", now + EPOCH_TEST_MS, 3)
            .unwrap()
            .len(),
        3
    );
    let mut corrupt = message("oversized");
    corrupt.file = Some(json!({"unused":"a".repeat(2 * 1024 * 1024)}));
    assert!(store.save(&corrupt, now).is_err());
}

#[test]
fn full_history_keeps_accepting_messages_and_bounds_the_presentation_window() {
    let store = ChatStore::open(Path::new(":memory:")).unwrap();
    let now = EPOCH_TEST_MS * 3;
    for index in 0..MAX_MESSAGES {
        store.save(&message(&format!("id-{index}")), now).unwrap();
    }
    let mut original = ChatEngine::new("owner".into(), ChatIdentity::generate(), store);
    original.set_friends(["peer".into()]);
    let (result, _) = ChatAction::SendText {
        peer: "peer".into(),
        text: "admitted".into(),
    }
    .execute(&mut original, "owner", now)
    .unwrap();
    let ChatResult::View(view) = result else {
        panic!("missing view");
    };
    assert_eq!(view.messages.len(), MAX_MESSAGES);
    assert_eq!(view.messages.last().unwrap().text, "admitted");
    assert_eq!(original.messages("peer", now).unwrap().len(), MAX_MESSAGES + 1);
}
