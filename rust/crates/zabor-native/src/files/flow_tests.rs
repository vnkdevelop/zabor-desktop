use super::*;
use crate::media::MediaEngine;
use libwebrtc::data_channel::DataChannelInit;

fn fixture() -> (MediaEngine, Arc<Credits>) {
    let (mut engine, _) = MediaEngine::new_data_only("alice".into());
    engine.authorize_peers(["bob".into()]);
    let _channel = engine
        .create_data_channel("bob", "credit-tests", DataChannelInit::default())
        .unwrap();
    let credits = Credits::new(
        "alice".into(),
        "bob".into(),
        engine.peer_lifetime("bob").unwrap(),
        Arc::new(AtomicBool::new(true)),
        Arc::new(AtomicBool::new(false)),
        &CancellationToken::new(),
        Arc::new(Notify::new()),
    );
    (engine, credits)
}

fn header() -> ChunkHeader {
    ChunkHeader {
        version: 1,
        sender_id: "alice".into(),
        target_id: "bob".into(),
        message_id: "message".into(),
        transfer_id: "transfer".into(),
        kind: "file-begin".into(),
        offset: None,
    }
}

fn receipt(permit: &Permit, header: &ChunkHeader, bytes: usize) -> Vec<u8> {
    let mut frame = PREFIX.to_vec();
    frame.extend(
        serde_json::to_vec(&Receipt::from_frame(header, bytes, &permit.credit_id).unwrap())
            .unwrap(),
    );
    frame
}

#[test]
fn rfc8841_fallback_and_header_overflow_are_strict() {
    assert_eq!(DEFAULT_MAX_MESSAGE_SIZE, 64 * 1024);
    assert_eq!(clamped_chunk_bytes(DEFAULT_MAX_MESSAGE_SIZE, 64).unwrap(), DEFAULT_MAX_MESSAGE_SIZE - 64);
    assert!(clamped_chunk_bytes(64, 64).is_err());
    assert!(clamped_chunk_bytes(32, 64).is_err());
    assert_eq!(clamped_chunk_bytes(MAX_CHUNK_BYTES, 0).unwrap(), MAX_CHUNK_BYTES);
}

#[test]
fn encoded_header_len_accepts_max_offset_chunk_header() {
    let (_engine, credits) = fixture();
    let mut header = header();
    let permit = credits.begin(&header, 16).unwrap();
    header.kind = "file-chunk".into();
    header.offset = Some(u64::MAX);
    let max_header_len = permit.encoded_header_len(&header).unwrap();
    header.offset = Some(0);
    let actual_frame = permit.encode(&header, &[1, 2, 3, 4]).unwrap();
    assert!(max_header_len >= actual_frame.len() - 4);
    let exact_zero_header_len = permit.encoded_header_len(&header).unwrap();
    assert_eq!(exact_zero_header_len, actual_frame.len() - 4);
}

#[tokio::test]
async fn repeated_begin_is_rejected_after_exact_consumption() {
    let (_engine, credits) = fixture();
    let header = header();
    let permit = credits.begin(&header, 16 * 1024).unwrap();
    let waiting = permit.expect(&header, 0).unwrap();
    assert!(credits.receive(&receipt(&permit, &header, 0)));
    permit
        .wait(waiting, &CancellationToken::new())
        .await
        .unwrap();
    assert!(permit.expect(&header, 0).is_err());
}

#[tokio::test]
async fn noncontiguous_chunk_is_rejected_before_sending() {
    let (_engine, credits) = fixture();
    let mut header = header();
    let permit = credits.begin(&header, 16 * 1024).unwrap();
    let waiting = permit.expect(&header, 0).unwrap();
    assert!(credits.receive(&receipt(&permit, &header, 0)));
    permit
        .wait(waiting, &CancellationToken::new())
        .await
        .unwrap();
    header.kind = "file-chunk".into();
    header.offset = Some(16 * 1024);
    assert!(permit.expect(&header, 16 * 1024).is_err());
}

#[test]
fn original_account_identifier_bounds_are_not_narrowed_to_message_bounds() {
    let mut header = header();
    header.sender_id = "a".repeat(4096);
    header.target_id = "b".repeat(4096);
    assert!(Receipt::from_frame(&header, 0, &"a".repeat(32)).is_ok());
}

#[tokio::test]
async fn held_begin_and_append_admit_no_following_frame_before_exact_consumption() {
    let (_engine, credits) = fixture();
    let mut header = header();
    let permit = credits.begin(&header, 8).unwrap();
    for bytes in [0, 4, 4] {
        let waiting = permit.expect(&header, bytes).unwrap();
        assert!(permit.expect(&header, bytes).is_err());
        let stop = CancellationToken::new();
        let wait = permit.wait(waiting, &stop);
        tokio::pin!(wait);
        assert!(tokio::time::timeout(Duration::from_millis(20), &mut wait)
            .await
            .is_err());
        assert!(credits.receive(&receipt(&permit, &header, bytes)));
        wait.await.unwrap();
        header.kind = "file-chunk".into();
        header.offset = Some(header.offset.unwrap_or(0) + bytes as u64);
    }
    header.kind = "file-complete".into();
    header.offset = None;
    let waiting = permit.expect(&header, 0).unwrap();
    credits.receive(&receipt(&permit, &header, 0));
    permit
        .wait(waiting, &CancellationToken::new())
        .await
        .unwrap();
    assert!(permit.expect(&header, 0).is_err());
}

#[tokio::test]
async fn pipelined_window_requires_exact_ordered_receipts_and_bounds_in_flight_frames() {
    let (_engine, credits) = fixture();
    let begin_header = header();
    let mut chunk = header();
    chunk.kind = "file-chunk".into();
    let chunk_count = MAX_INFLIGHT - 1;
    let total_size = (chunk_count as u64) * 4;
    let permit = credits.begin(&begin_header, total_size).unwrap();
    let begin_wait = permit.expect_pipelined(&begin_header, 0).unwrap();
    let mut frames = Vec::with_capacity(chunk_count);
    let mut waits = Vec::with_capacity(chunk_count);
    for index in 0..chunk_count {
        chunk.offset = Some((index as u64) * 4);
        frames.push(receipt(&permit, &chunk, 4));
        waits.push(permit.expect_pipelined(&chunk, 4).unwrap());
    }
    chunk.offset = Some(total_size);
    assert!(permit.expect_pipelined(&chunk, 4).is_err());
    assert!(permit.expect(&chunk, 4).is_err());
    let stop = CancellationToken::new();
    assert!(credits.receive(&frames[1]));
    assert!(credits.receive(&receipt(&permit, &begin_header, 0)));
    permit.wait(begin_wait, &stop).await.unwrap();
    for bytes in frames {
        assert!(credits.receive(&bytes));
        let wait = waits.remove(0);
        permit.wait(wait, &stop).await.unwrap();
    }
    let mut complete = header();
    complete.kind = "file-complete".into();
    let complete_wait = permit.expect_pipelined(&complete, 0).unwrap();
    credits.receive(&receipt(&permit, &complete, 0));
    permit.wait(complete_wait, &stop).await.unwrap();
    assert!(permit.expect_pipelined(&complete, 0).is_err());
}

#[tokio::test]
async fn wrong_duplicate_and_previous_phase_receipts_never_release_a_current_frame() {
    let (_engine, credits) = fixture();
    let mut header = header();
    let permit = credits.begin(&header, 8).unwrap();
    let mut waiting = permit.expect(&header, 0).unwrap();
    let expected = Receipt::from_frame(&header, 0, &permit.credit_id).unwrap();
    for field in [
        "senderId",
        "targetId",
        "messageId",
        "transferId",
        "creditId",
        "phase",
        "offset",
    ] {
        let mut value = serde_json::to_value(&expected).unwrap();
        value[field] = match field {
            "phase" => serde_json::json!("chunk"),
            "offset" => serde_json::json!(1),
            _ => serde_json::json!("wrong"),
        };
        let mut packet = PREFIX.to_vec();
        packet.extend(serde_json::to_vec(&value).unwrap());
        assert!(credits.receive(&packet));
        assert_eq!(waiting.try_recv(), Err(oneshot::error::TryRecvError::Empty));
    }
    let begin_receipt = receipt(&permit, &header, 0);
    assert!(credits.receive(&begin_receipt));
    permit
        .wait(waiting, &CancellationToken::new())
        .await
        .unwrap();
    header.kind = "file-chunk".into();
    header.offset = Some(0);
    let mut waiting = permit.expect(&header, 8).unwrap();
    for _ in 0..3 {
        assert!(credits.receive(&begin_receipt));
        assert_eq!(waiting.try_recv(), Err(oneshot::error::TryRecvError::Empty));
    }
    assert!(credits.receive(&receipt(&permit, &header, 8)));
    permit
        .wait(waiting, &CancellationToken::new())
        .await
        .unwrap();
}

#[tokio::test]
async fn recreated_transfer_id_requires_a_new_credit_identity() {
    let (_engine, credits) = fixture();
    let header = header();
    let old = credits.begin(&header, 0).unwrap();
    let waiting = old.expect(&header, 0).unwrap();
    let stale = receipt(&old, &header, 0);
    drop(old);
    assert!(waiting.await.is_err());
    let replacement = credits.begin(&header, 0).unwrap();
    let mut waiting = replacement.expect(&header, 0).unwrap();
    assert!(credits.receive(&stale));
    assert_eq!(waiting.try_recv(), Err(oneshot::error::TryRecvError::Empty));
    assert!(credits.receive(&receipt(&replacement, &header, 0)));
    replacement
        .wait(waiting, &CancellationToken::new())
        .await
        .unwrap();
}

#[test]
fn transfer_capacity_and_drop_preserve_sibling_waits() {
    let (_engine, credits) = fixture();
    let mut permits = Vec::new();
    let mut waits = Vec::new();
    for index in 0..MAX_TRANSFERS {
        let mut header = header();
        header.transfer_id = format!("transfer-{index}");
        let permit = credits.begin(&header, 0).unwrap();
        waits.push(permit.expect(&header, 0).unwrap());
        permits.push(permit);
    }
    assert!(credits.begin(&header(), 0).is_err());
    drop(permits.pop());
    assert_eq!(
        waits.pop().unwrap().try_recv(),
        Err(oneshot::error::TryRecvError::Closed)
    );
    assert!(credits.begin(&header(), 0).is_ok());
    for mut waiting in waits {
        assert_eq!(waiting.try_recv(), Err(oneshot::error::TryRecvError::Empty));
    }
}

#[tokio::test]
async fn cancellation_closed_binding_failed_binding_and_retired_peer_stop_waits() {
    for mode in ["job", "binding", "failed", "peer"] {
        let (mut engine, credits) = fixture();
        let header = header();
        let permit = credits.begin(&header, 0).unwrap();
        let waiting = permit.expect(&header, 0).unwrap();
        let stop = CancellationToken::new();
        match mode {
            "job" => stop.cancel(),
            "binding" => {
                credits.active.store(false, Ordering::Release);
                credits.close();
            }
            "failed" => {
                credits.failed.store(true, Ordering::Release);
                credits.close();
            }
            _ => engine.disconnect_peer("bob"),
        }
        assert!(
            tokio::time::timeout(Duration::from_secs(1), permit.wait(waiting, &stop))
                .await
                .unwrap()
                .is_err()
        );
        drop(permit);
        assert!(credits.transfers.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn replacement_binding_cannot_consume_an_original_binding_receipt() {
    let (engine, original) = fixture();
    let replacement = Credits::new(
        "alice".into(),
        "bob".into(),
        engine.peer_lifetime("bob").unwrap(),
        Arc::new(AtomicBool::new(true)),
        Arc::new(AtomicBool::new(false)),
        &CancellationToken::new(),
        Arc::new(Notify::new()),
    );
    let header = header();
    let old = original.begin(&header, 0).unwrap();
    let old_waiting = old.expect(&header, 0).unwrap();
    let new = replacement.begin(&header, 0).unwrap();
    let mut new_waiting = new.expect(&header, 0).unwrap();
    original.active.store(false, Ordering::Release);
    original.close();
    let old_receipt = receipt(&old, &header, 0);
    assert!(replacement.receive(&old_receipt));
    assert!(original.receive(&old_receipt));
    assert_eq!(
        new_waiting.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    );
    assert!(old
        .wait(old_waiting, &CancellationToken::new())
        .await
        .is_err());
    replacement.receive(&receipt(&new, &header, 0));
    new.wait(new_waiting, &CancellationToken::new())
        .await
        .unwrap();
}

#[tokio::test]
async fn incomplete_oversized_and_empty_chunk_progress_are_rejected() {
    let (_engine, credits) = fixture();
    let mut header = header();
    let permit = credits.begin(&header, 8).unwrap();
    let waiting = permit.expect(&header, 0).unwrap();
    credits.receive(&receipt(&permit, &header, 0));
    permit
        .wait(waiting, &CancellationToken::new())
        .await
        .unwrap();
    header.kind = "file-complete".into();
    assert!(permit.expect(&header, 0).is_err());
    header.kind = "file-chunk".into();
    header.offset = Some(0);
    assert!(permit.expect(&header, 0).is_err());
    assert!(permit.expect(&header, 9).is_err());
    assert!(permit.expect(&header, 192 * 1024 + 1).is_err());
    header.offset = Some(u64::MAX);
    assert!(permit.expect(&header, 1).is_err());
}

#[test]
fn unsupported_malformed_and_foreign_frames_are_not_admitted() {
    let (_engine, credits) = fixture();
    let mut incoming = header();
    incoming.sender_id = "bob".into();
    incoming.target_id = "alice".into();
    let controlled = encode(&incoming, &[], &"a".repeat(32)).unwrap();
    assert!(credits.accepts(&controlled));
    let legacy = super::super::encode_frame(&incoming, &[]).unwrap();
    assert!(!credits.accepts(&legacy));
    assert!(!credits.receive(&legacy));
    assert!(!credits.accepts(&encode(&header(), &[], &"a".repeat(32)).unwrap()));
    for packet in [
        vec![],
        vec![0; 3],
        [PREFIX, b"{}"][..].concat(),
        [PREFIX, &vec![b'a'; MAX_RECEIPT + 1]][..].concat(),
    ] {
        assert!(!credits.accepts(&packet));
        assert!(credits.transfers.lock().unwrap().is_empty());
    }
}

#[test]
fn maximum_escaped_account_ids_fit_the_original_control_bound() {
    let mut header = header();
    header.sender_id = "\\".repeat(4096);
    header.target_id = "\"".repeat(4096);
    header.message_id = "\\".repeat(128);
    header.transfer_id = "\"".repeat(128);
    let credit = "f".repeat(32);
    let frame = encode(&header, &[], &credit).unwrap();
    let receipt = frame_receipt(&frame).unwrap();
    assert!(serde_json::to_vec(&receipt).unwrap().len() <= MAX_RECEIPT);
    header.sender_id.push('a');
    assert!(encode(&header, &[], &credit).is_err());
}
