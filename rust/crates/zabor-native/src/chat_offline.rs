use crate::chat::{ChatEngine, ChatError};
use crate::chat_crypto::{decrypt_v2_x3dh, encrypt_v2_x3dh, ChatIdentity, ChatPreKeyStore};
use crate::chat_store::valid_epoch_name;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub const MAX_OFFLINE_ENVELOPE_BYTES: usize = 32 * 1024;
pub const MAX_OFFLINE_BATCH: usize = 64;
pub const MAX_OFFLINE_ACK: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfflineError {
    EpochMismatch,
    Poison,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecipientBundle {
    pub user_id: String,
    pub public_key_jwk: String,
    pub fingerprint: String,
    pub signed_pre_key_id: i32,
    pub signed_pre_key_jwk: String,
    #[serde(default, deserialize_with = "deserialize_bytes")]
    pub signed_pre_key_signature: Vec<u8>,
    pub signed_pre_key_epoch: String,
    pub one_time_pre_key_id: Option<i32>,
    pub one_time_pre_key_jwk: Option<String>,
    pub key_version: i32,
}

fn deserialize_bytes<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    match value {
        Value::Array(items) => items
            .into_iter()
            .map(|item| item.as_u64().and_then(|number| u8::try_from(number).ok()).ok_or_else(|| serde::de::Error::custom("bad byte")))
            .collect(),
        Value::String(text) => base64::engine::general_purpose::STANDARD
            .decode(text)
            .map_err(serde::de::Error::custom),
        _ => Err(serde::de::Error::custom("expected bytes")),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfflineSubmit {
    pub envelope_id: String,
    pub epoch: String,
    pub recipient_id: String,
    pub version: i32,
    pub kind: String,
    pub sender_ephemeral_jwk: String,
    pub recipient_signed_pre_key_id: i32,
    pub recipient_one_time_pre_key_id: Option<i32>,
    #[serde(serialize_with = "serialize_bytes")]
    pub ciphertext: Vec<u8>,
    pub size_bytes: i32,
}

fn serialize_bytes<S>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.serialize_str(&base64::engine::general_purpose::STANDARD.encode(bytes))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfflineEnvelope {
    pub id: String,
    pub envelope_id: String,
    pub epoch: String,
    pub sender_id: String,
    pub version: i32,
    pub kind: String,
    pub sender_ephemeral_jwk: String,
    pub recipient_signed_pre_key_id: i32,
    pub recipient_one_time_pre_key_id: Option<i32>,
    #[serde(default, deserialize_with = "deserialize_bytes")]
    pub ciphertext: Vec<u8>,
    #[serde(default)]
    pub size_bytes: i32,
    #[serde(default)]
    pub created_at_utc: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfflineEnvelopeBatch {
    #[serde(default)]
    pub envelopes: Vec<OfflineEnvelope>,
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub next_created_at_utc: Option<String>,
    #[serde(default)]
    pub next_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OfflineSendResult {
    pub status: String,
    #[serde(default)]
    pub envelope_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfflineOutboxItem {
    pub envelope_id: String,
    pub kind: &'static str,
    pub plaintext: String,
    pub message_id: Option<String>,
    pub read_sequence: Option<i64>,
}

pub fn valid_kind(kind: &str) -> bool {
    matches!(kind, "message" | "message-delete" | "file-delete" | "clear" | "file-meta" | "read-through")
}

pub fn encrypt_offline_envelope(
    identity: &ChatIdentity,
    sender_id: &str,
    bundle: &RecipientBundle,
    epoch: &str,
    envelope_id: &str,
    kind: &str,
    plaintext: &str,
) -> Result<OfflineSubmit, OfflineError> {
    if !valid_epoch_name(epoch) || !valid_kind(kind) || envelope_id.is_empty() || envelope_id.len() > 128 {
        return Err(OfflineError::Poison);
    }
    if bundle.signed_pre_key_epoch != epoch || bundle.user_id.is_empty() {
        return Err(OfflineError::EpochMismatch);
    }
    let encrypted = encrypt_v2_x3dh(
        identity,
        sender_id,
        &bundle.user_id,
        &bundle.public_key_jwk,
        bundle.signed_pre_key_id,
        &bundle.signed_pre_key_jwk,
        &bundle.signed_pre_key_signature,
        bundle.one_time_pre_key_id,
        bundle.one_time_pre_key_jwk.as_deref(),
        epoch,
        envelope_id,
        plaintext,
    )
    .map_err(|_| OfflineError::Poison)?;
    if encrypted.ciphertext.len() > MAX_OFFLINE_ENVELOPE_BYTES {
        return Err(OfflineError::Poison);
    }
    Ok(OfflineSubmit {
        envelope_id: envelope_id.to_string(),
        epoch: epoch.to_string(),
        recipient_id: bundle.user_id.clone(),
        version: 2,
        kind: kind.to_string(),
        sender_ephemeral_jwk: encrypted.sender_ephemeral_jwk,
        recipient_signed_pre_key_id: encrypted.recipient_signed_pre_key_id,
        recipient_one_time_pre_key_id: encrypted.recipient_one_time_pre_key_id,
        size_bytes: encrypted.ciphertext.len() as i32,
        ciphertext: encrypted.ciphertext,
    })
}

pub fn decrypt_offline_envelope(
    identity: &ChatIdentity,
    sender_identity_jwk: &str,
    recipient_id: &str,
    envelope: &OfflineEnvelope,
    prekeys: &mut ChatPreKeyStore,
    expected_epoch: &str,
) -> Result<Zeroizing<String>, OfflineError> {
    if envelope.epoch != expected_epoch || !valid_epoch_name(&envelope.epoch) {
        return Err(OfflineError::EpochMismatch);
    }
    if envelope.version != 2
        || !valid_kind(&envelope.kind)
        || envelope.ciphertext.len() < 28
        || envelope.ciphertext.len() > MAX_OFFLINE_ENVELOPE_BYTES
        || (envelope.size_bytes > 0 && envelope.size_bytes as usize > MAX_OFFLINE_ENVELOPE_BYTES)
    {
        return Err(OfflineError::Poison);
    }
    let signed_private = prekeys
        .signed_private_for_id(envelope.recipient_signed_pre_key_id)
        .map_err(|_| OfflineError::Poison)?
        .ok_or(OfflineError::Poison)?;
    let one_time_private = match envelope.recipient_one_time_pre_key_id {
        Some(id) => Some(
            prekeys
                .one_time_private(id)
                .map_err(|_| OfflineError::Poison)?
                .ok_or(OfflineError::Poison)?,
        ),
        None => None,
    };
    let plaintext = decrypt_v2_x3dh(
        identity,
        sender_identity_jwk,
        &envelope.sender_id,
        recipient_id,
        &envelope.epoch,
        &envelope.envelope_id,
        &envelope.sender_ephemeral_jwk,
        envelope.recipient_signed_pre_key_id,
        &signed_private,
        envelope.recipient_one_time_pre_key_id,
        one_time_private.as_ref(),
        &envelope.ciphertext,
    )
    .map_err(|_| OfflineError::Poison)?;
    if let Some(id) = envelope.recipient_one_time_pre_key_id {
        let _ = prekeys.take_one_time_private(id).map_err(|_| OfflineError::Poison)?;
    }
    Ok(plaintext)
}

#[derive(Default)]
pub struct OfflineBatchOutcome {
    pub tombstones_applied: usize,
    pub messages_applied: usize,
    pub acked_ids: Vec<String>,
    pub poison_ids: Vec<String>,
    pub deferred_ids: Vec<String>,
    pub reply_packets: Vec<crate::chat::OutboundPacket>,
}

impl OfflineBatchOutcome {
    pub fn ack_batches(&self) -> Vec<Vec<String>> {
        self.acked_ids.chunks(MAX_OFFLINE_ACK).map(|chunk| chunk.to_vec()).collect()
    }
}

pub fn apply_offline_envelopes(
    engine: &mut ChatEngine,
    envelopes: &[OfflineEnvelope],
    sender_identity_jwk: &dyn Fn(&str) -> Option<String>,
    prekeys: &mut ChatPreKeyStore,
    expected_epoch: &str,
    now: i64,
) -> OfflineBatchOutcome {
    let mut outcome = OfflineBatchOutcome::default();
    if prekeys.unavailable {
        outcome.deferred_ids = envelopes.iter().map(|envelope| envelope.id.clone()).collect();
        return outcome;
    }
    let mut tombstones = Vec::<(String, Value)>::new();
    let mut messages = Vec::<(String, Value)>::new();
    for envelope in envelopes {
        if !crate::chat_store::valid_epoch_name(&envelope.epoch) || envelope.kind.is_empty() {
            outcome.poison_ids.push(envelope.id.clone());
            outcome.acked_ids.push(envelope.id.clone());
            continue;
        }
        if !engine.is_friend(&envelope.sender_id) {
            record_poison("offline_unknown_sender");
            outcome.poison_ids.push(envelope.id.clone());
            outcome.acked_ids.push(envelope.id.clone());
            continue;
        }
        let Some(sender_jwk) = sender_identity_jwk(&envelope.sender_id) else {
            record_poison("offline_sender_key_deferred");
            outcome.deferred_ids.push(envelope.id.clone());
            continue;
        };
        let plaintext = match decrypt_offline_envelope(engine.identity(), &sender_jwk, engine.owner(), envelope, prekeys, expected_epoch) {
            Ok(plaintext) => plaintext,
            Err(OfflineError::EpochMismatch) => {
                record_poison("offline_epoch_mismatch");
                outcome.poison_ids.push(envelope.id.clone());
                outcome.acked_ids.push(envelope.id.clone());
                continue;
            }
            Err(OfflineError::Poison) => {
                record_poison("offline_poison");
                outcome.poison_ids.push(envelope.id.clone());
                outcome.acked_ids.push(envelope.id.clone());
                continue;
            }
        };
        let Ok(packet) = serde_json::from_str::<Value>(plaintext.as_str()) else {
            record_poison("offline_bad_json");
            outcome.poison_ids.push(envelope.id.clone());
            outcome.acked_ids.push(envelope.id.clone());
            continue;
        };
        let packet = if envelope.kind == "file-meta" {
            match &packet["message"] {
                Value::Object(_) => json!({"type":"message","message": packet["message"]}),
                _ => packet,
            }
        } else {
            packet
        };
        let packet_type = packet["type"].as_str().unwrap_or("");
        let is_tombstone = matches!(packet_type, "message-delete" | "file-delete" | "clear" | "sync-deletions");
        if is_tombstone {
            tombstones.push((envelope.id.clone(), packet));
        } else {
            messages.push((envelope.id.clone(), packet));
        }
    }
    for (id, packet) in tombstones.into_iter().chain(messages.into_iter()) {
        let is_message = !matches!(
            packet["type"].as_str(),
            Some("message-delete" | "file-delete" | "clear" | "sync-deletions")
        );
        let envelope_sender = envelopes
            .iter()
            .find(|envelope| envelope.id == id)
            .map(|envelope| envelope.sender_id.clone())
            .unwrap_or_default();
        match engine.apply_offline_packet_with_replies(&envelope_sender, packet, now) {
            Ok(replies) => {
                if is_message {
                    outcome.messages_applied += 1;
                } else {
                    outcome.tombstones_applied += 1;
                }
                outcome.reply_packets.extend(replies);
                outcome.acked_ids.push(id);
            }
            Err(error) => {
                record_poison(if matches!(error, ChatError::EpochMismatch) { "offline_epoch_mismatch" } else { "offline_apply_failed" });
                outcome.poison_ids.push(id.clone());
                outcome.acked_ids.push(id);
            }
        }
    }
    outcome
}

fn digest_envelope_id(tag: &str, parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.as_bytes());
        hasher.update([0_u8]);
    }
    let digest = hasher.finalize();
    let mut id = String::with_capacity(2 + digest.len() * 2);
    id.push_str(tag);
    id.push(':');
    for byte in digest {
        id.push_str(&format!("{byte:02x}"));
    }
    id
}

pub fn offline_outbox_items(
    engine: &ChatEngine,
    peer: &str,
    now: i64,
) -> Result<Vec<OfflineOutboxItem>, ChatError> {
    let owner = engine.owner();
    let mut items = Vec::new();
    let cleared = engine
        .store()
        .cleared_through_seq(owner, peer)
        .map_err(|_| ChatError::Storage)?;
    if cleared > 0 {
        let raw = cleared.to_string();
        items.push(OfflineOutboxItem {
            envelope_id: digest_envelope_id("c", &[owner, peer, &raw]),
            kind: "clear",
            plaintext: json!({"type":"clear","clearedThroughSequence":cleared}).to_string(),
            message_id: None,
            read_sequence: None,
        });
    }
    let deleted_messages = engine
        .store()
        .deletions(owner, peer, false)
        .map_err(|_| ChatError::Storage)?;
    for id in deleted_messages.into_iter().take(128) {
        items.push(OfflineOutboxItem {
            envelope_id: digest_envelope_id("d", &[id.as_str()]),
            kind: "message-delete",
            plaintext: json!({"type":"message-delete","messageId":id}).to_string(),
            message_id: None,
            read_sequence: None,
        });
    }
    let deleted_files = engine
        .store()
        .file_deletions(owner, peer, false, now)
        .map_err(|_| ChatError::Storage)?;
    for id in deleted_files.into_iter().take(64) {
        items.push(OfflineOutboxItem {
            envelope_id: digest_envelope_id("f", &[id.as_str()]),
            kind: "file-delete",
            plaintext: json!({"type":"file-delete","messageId":id}).to_string(),
            message_id: None,
            read_sequence: None,
        });
    }
    for message in engine.messages(peer, now)? {
        if message.sender_id != owner || message.delivery != "pending" {
            continue;
        }
        let file = if message.kind == "file" {
            let Some(file) = message.file.as_ref() else {
                continue;
            };
            json!({"name":file["name"],"size":file["size"],"sha256":file["sha256"]})
        } else {
            Value::Null
        };
        let plaintext = json!({
            "type":"message",
            "message":{
                "id":message.id,
                "senderId":message.sender_id,
                "targetId":message.target_id,
                "kind":message.kind,
                "text":message.text,
                "createdAt":message.created_at,
                "sequence":message.sequence,
                "file":file,
            }
        });
        let kind = if message.kind == "file" { "file-meta" } else { "message" };
        items.push(OfflineOutboxItem {
            envelope_id: digest_envelope_id("m", &[message.id.as_str()]),
            kind,
            plaintext: plaintext.to_string(),
            message_id: Some(message.id),
            read_sequence: None,
        });
    }
    if let Some(read_seq) = engine.pending_offline_read_sequence(peer, now)? {
        let raw = read_seq.to_string();
        items.push(OfflineOutboxItem {
            envelope_id: digest_envelope_id("r", &[owner, peer, &raw]),
            kind: "read-through",
            plaintext: json!({"type":"read-through","sequence":read_seq}).to_string(),
            message_id: None,
            read_sequence: Some(read_seq),
        });
    }
    Ok(items)
}

fn record_poison(code: &str) {
    crate::flight_recorder::global().record(
        crate::flight_recorder::DiagnosticEventKind::Chat,
        code,
        "offline_envelope_dropped",
    );
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncTrigger {
    SessionReady,
    PeerJoined(String),
    EnvelopeAvailable(String),
    EpochChanged(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncTask {
    pub epoch: String,
    pub peer: Option<String>,
    pub due_ms: u64,
}

pub struct ChatSyncCoordinator {
    epoch: String,
    inflight: std::collections::BTreeSet<(String, String)>,
    pending: std::collections::BTreeSet<(String, String)>,
    max_parallel: usize,
}

impl ChatSyncCoordinator {
    pub fn new(epoch: impl Into<String>) -> Self {
        Self {
            epoch: epoch.into(),
            inflight: std::collections::BTreeSet::new(),
            pending: std::collections::BTreeSet::new(),
            max_parallel: 3,
        }
    }

    pub fn set_epoch(&mut self, epoch: impl Into<String>) {
        let epoch = epoch.into();
        if epoch != self.epoch {
            self.epoch = epoch;
            self.inflight.clear();
            self.pending.clear();
        }
    }

    pub fn on_trigger(&mut self, trigger: SyncTrigger, now_ms: u64, seed: u64) -> Option<SyncTask> {
        match trigger {
            SyncTrigger::SessionReady => Some(SyncTask {
                epoch: self.epoch.clone(),
                peer: None,
                due_ms: now_ms.saturating_add(jitter_ms(seed)),
            }),
            SyncTrigger::PeerJoined(peer) => {
                let key = (self.epoch.clone(), peer.clone());
                if self.inflight.contains(&key) || self.pending.contains(&key) {
                    return None;
                }
                if self.inflight.len() >= self.max_parallel {
                    self.pending.insert(key);
                    return None;
                }
                self.inflight.insert(key);
                Some(SyncTask {
                    epoch: self.epoch.clone(),
                    peer: Some(peer),
                    due_ms: now_ms.saturating_add(jitter_ms(seed)),
                })
            }
            SyncTrigger::EnvelopeAvailable(peer) => {
                let key = (self.epoch.clone(), peer.clone());
                if self.inflight.contains(&key) || self.pending.contains(&key) {
                    return None;
                }
                if self.inflight.len() >= self.max_parallel {
                    self.pending.insert(key);
                    return None;
                }
                self.inflight.insert(key);
                Some(SyncTask {
                    epoch: self.epoch.clone(),
                    peer: Some(peer),
                    due_ms: now_ms.saturating_add(25),
                })
            }
            SyncTrigger::EpochChanged(epoch) => {
                self.set_epoch(epoch.clone());
                Some(SyncTask {
                    epoch,
                    peer: None,
                    due_ms: now_ms.saturating_add(jitter_ms(seed)),
                })
            }
        }
    }

    pub fn complete(&mut self, task: &SyncTask, now_ms: u64) -> Option<SyncTask> {
        if task.epoch != self.epoch {
            return None;
        }
        if let Some(peer) = &task.peer {
            self.inflight.remove(&(self.epoch.clone(), peer.clone()));
        }
        while self.inflight.len() < self.max_parallel {
            let next = self.pending.iter().next().cloned()?;
            self.pending.remove(&next);
            self.inflight.insert(next.clone());
            return Some(SyncTask {
                epoch: self.epoch.clone(),
                peer: Some(next.1),
                due_ms: now_ms.saturating_add(jitter_ms(now_ms)),
            });
        }
        None
    }

    pub fn inflight_count(&self) -> usize {
        self.inflight.len()
    }
}

fn jitter_ms(seed: u64) -> u64 {
    500 + (seed % 2501)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::ChatEngine;
    use crate::chat_store::ChatMessage;
    use crate::chat_crypto::ChatPreKeyStore;
    use crate::chat_store::ChatStore;

    fn identities_and_bundle() -> (ChatIdentity, ChatIdentity, ChatPreKeyStore, RecipientBundle) {
        let alice = ChatIdentity::generate();
        let bob = ChatIdentity::generate();
        let mut prekeys = ChatPreKeyStore::default();
        let (spk_id, spk_jwk) = prekeys.ensure_signed("2026-12", 5).unwrap();
        prekeys.replenish(20).unwrap();
        let signature = bob
            .sign(crate::chat_crypto::signed_pre_key_input(&spk_jwk, spk_id, "2026-12").as_bytes())
            .unwrap();
        let keys = prekeys.public_one_time_keys().unwrap();
        let (opk_id, opk_jwk) = keys[0].clone();
        let bob_public = crate::chat_crypto::canonical_public_jwk(&bob.public_key().unwrap()).unwrap().to_string();
        let bundle = RecipientBundle {
            user_id: "bob".into(),
            public_key_jwk: bob_public,
            fingerprint: "00".repeat(32),
            signed_pre_key_id: spk_id,
            signed_pre_key_jwk: spk_jwk,
            signed_pre_key_signature: signature,
            signed_pre_key_epoch: "2026-12".into(),
            one_time_pre_key_id: Some(opk_id),
            one_time_pre_key_jwk: Some(opk_jwk),
            key_version: 1,
        };
        (alice, bob, prekeys, bundle)
    }

    #[test]
    fn offline_envelope_roundtrip_and_consumed_private_opk() {
        let (alice, bob, mut prekeys, bundle) = identities_and_bundle();
        let submit = encrypt_offline_envelope(
            &alice,
            "alice",
            &bundle,
            "2026-12",
            "env-1",
            "message",
            "{\"type\":\"message\"}",
        )
        .unwrap();
        let alice_public = crate::chat_crypto::canonical_public_jwk(&alice.public_key().unwrap()).unwrap().to_string();
        let envelope = OfflineEnvelope {
            id: "server-1".into(),
            envelope_id: submit.envelope_id,
            epoch: submit.epoch,
            sender_id: "alice".into(),
            version: submit.version,
            kind: submit.kind,
            sender_ephemeral_jwk: submit.sender_ephemeral_jwk,
            recipient_signed_pre_key_id: submit.recipient_signed_pre_key_id,
            recipient_one_time_pre_key_id: submit.recipient_one_time_pre_key_id,
            ciphertext: submit.ciphertext,
            size_bytes: submit.size_bytes,
            created_at_utc: String::new(),
        };
        let plaintext = decrypt_offline_envelope(&bob, &alice_public, "bob", &envelope, &mut prekeys, "2026-12").unwrap();
        assert_eq!(plaintext.as_str(), "{\"type\":\"message\"}");
        assert!(prekeys.one_time_private(bundle.one_time_pre_key_id.unwrap()).unwrap().is_none());
        let replayed = decrypt_offline_envelope(&bob, &alice_public, "bob", &envelope, &mut prekeys, "2026-12");
        assert!(matches!(replayed, Err(OfflineError::Poison)));
    }

    #[test]
    fn failed_aead_keeps_one_time_private_key_and_signed_prekey_grace_covers_rotation() {
        let (alice, bob, mut prekeys, bundle) = identities_and_bundle();
        let submit = encrypt_offline_envelope(
            &alice,
            "alice",
            &bundle,
            "2026-12",
            "env-tampered",
            "message",
            "{\"type\":\"message\"}",
        )
        .unwrap();
        let alice_public = crate::chat_crypto::canonical_public_jwk(&alice.public_key().unwrap()).unwrap().to_string();
        let envelope = OfflineEnvelope {
            id: "server-tampered".into(),
            envelope_id: submit.envelope_id,
            epoch: submit.epoch,
            sender_id: "alice".into(),
            version: submit.version,
            kind: submit.kind,
            sender_ephemeral_jwk: submit.sender_ephemeral_jwk,
            recipient_signed_pre_key_id: submit.recipient_signed_pre_key_id,
            recipient_one_time_pre_key_id: submit.recipient_one_time_pre_key_id,
            ciphertext: submit.ciphertext,
            size_bytes: submit.size_bytes,
            created_at_utc: String::new(),
        };
        let mut tampered = envelope.clone();
        let last = tampered.ciphertext.len() - 1;
        tampered.ciphertext[last] ^= 0x01;
        let opk_id = bundle.one_time_pre_key_id.unwrap();
        assert!(matches!(
            decrypt_offline_envelope(&bob, &alice_public, "bob", &tampered, &mut prekeys, "2026-12"),
            Err(OfflineError::Poison)
        ));
        assert!(prekeys.one_time_private(opk_id).unwrap().is_some());
        let (new_id, _) = prekeys.ensure_signed("2027-01", 10).unwrap();
        assert_ne!(new_id, bundle.signed_pre_key_id);
        let plaintext = decrypt_offline_envelope(&bob, &alice_public, "bob", &envelope, &mut prekeys, "2026-12").unwrap();
        assert_eq!(plaintext.as_str(), "{\"type\":\"message\"}");
        assert!(prekeys.one_time_private(opk_id).unwrap().is_none());
    }

    #[test]
    fn missing_sender_key_defers_envelope_without_ack() {
        let (alice, _bob, mut prekeys, bundle) = identities_and_bundle();
        let submit = encrypt_offline_envelope(
            &alice,
            "alice",
            &bundle,
            "2026-12",
            "env-deferred",
            "message",
            "{\"type\":\"message\"}",
        )
        .unwrap();
        let envelope = OfflineEnvelope {
            id: "server-deferred".into(),
            envelope_id: submit.envelope_id,
            epoch: submit.epoch,
            sender_id: "alice".into(),
            version: submit.version,
            kind: submit.kind,
            sender_ephemeral_jwk: submit.sender_ephemeral_jwk,
            recipient_signed_pre_key_id: submit.recipient_signed_pre_key_id,
            recipient_one_time_pre_key_id: submit.recipient_one_time_pre_key_id,
            ciphertext: submit.ciphertext,
            size_bytes: submit.size_bytes,
            created_at_utc: String::new(),
        };
        let store = ChatStore::open_with_epoch(std::path::Path::new(":memory:"), "2026-12").unwrap();
        let now = 1_797_292_800_000;
        let mut engine = ChatEngine::new("bob".into(), ChatIdentity::generate(), store);
        engine.set_friends(["alice".into()]);
        engine.set_epoch("2026-12");
        let outcome = apply_offline_envelopes(&mut engine, &[envelope], &|_sender: &str| None, &mut prekeys, "2026-12", now);
        assert_eq!(outcome.deferred_ids, vec!["server-deferred".to_string()]);
        assert!(outcome.acked_ids.is_empty());
        assert!(outcome.poison_ids.is_empty());
    }

    #[test]
    fn offline_batch_applies_tombstones_before_messages_and_acks_after_store() {
        let (alice, bob, mut prekeys, bundle) = identities_and_bundle();
        let alice_public = crate::chat_crypto::canonical_public_jwk(&alice.public_key().unwrap()).unwrap().to_string();
        let make = |id: &str, kind: &str, payload: &str, opk: Option<(i32, String)>| {
            let mut local_bundle = bundle.clone();
            local_bundle.one_time_pre_key_id = opk.as_ref().map(|item| item.0);
            local_bundle.one_time_pre_key_jwk = opk.as_ref().map(|item| item.1.clone());
            let submit = encrypt_offline_envelope(&alice, "alice", &local_bundle, "2026-12", id, kind, payload).unwrap();
            OfflineEnvelope {
                id: format!("server-{id}"),
                envelope_id: submit.envelope_id,
                epoch: submit.epoch,
                sender_id: "alice".into(),
                version: submit.version,
                kind: submit.kind,
                sender_ephemeral_jwk: submit.sender_ephemeral_jwk,
                recipient_signed_pre_key_id: submit.recipient_signed_pre_key_id,
                recipient_one_time_pre_key_id: submit.recipient_one_time_pre_key_id,
                ciphertext: submit.ciphertext,
                size_bytes: submit.size_bytes,
                created_at_utc: String::new(),
            }
        };
        let store = ChatStore::open_with_epoch(std::path::Path::new(":memory:"), "2026-12").unwrap();
        let now = 1_797_292_800_000;
        store
            .save(
                &ChatMessage {
                    id: "old".into(),
                    owner_id: "bob".into(),
                    conversation_id: "alice".into(),
                    sender_id: "alice".into(),
                    target_id: "bob".into(),
                    kind: "text".into(),
                    text: "old".into(),
                    created_at: now,
                    sequence: 1,
                    delivery: "delivered".into(),
                    file: None,
                },
                now,
            )
            .unwrap();
        let mut engine = ChatEngine::new("bob".into(), bob, store);
        engine.set_friends(["alice".into()]);
        engine.set_epoch("2026-12");
        let task = ChatSyncCoordinator::new("2026-12")
            .on_trigger(SyncTrigger::PeerJoined("alice".into()), 0, 100)
            .unwrap();
        assert_eq!(task.due_ms, 600);
        let keys = prekeys.public_one_time_keys().unwrap();
        let message_packet = json!({"type":"message","message":{"id":"new","senderId":"alice","targetId":"bob","kind":"text","text":"hello","createdAt":now,"sequence":2,"file":null}});
        let delete_packet = json!({"type":"message-delete","messageId":"old"});
        let envelopes = vec![
            make("env-msg", "message", &message_packet.to_string(), Some((keys[0].0, keys[0].1.clone()))),
            make("env-del", "message-delete", &delete_packet.to_string(), Some((keys[1].0, keys[1].1.clone()))),
        ];
        let lookup = |_sender: &str| Some(alice_public.clone());
        let outcome = apply_offline_envelopes(&mut engine, &envelopes, &lookup, &mut prekeys, "2026-12", now);
        assert_eq!(outcome.tombstones_applied, 1);
        assert_eq!(outcome.messages_applied, 1);
        assert_eq!(outcome.acked_ids.len(), 2);
        let messages = engine.messages("alice", now).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].id, "new");
        let poison = OfflineEnvelope {
            id: "poison".into(),
            envelope_id: "bad".into(),
            epoch: "2026-12".into(),
            sender_id: "alice".into(),
            version: 2,
            kind: "message".into(),
            sender_ephemeral_jwk: envelopes[0].sender_ephemeral_jwk.clone(),
            recipient_signed_pre_key_id: 5,
            recipient_one_time_pre_key_id: None,
            ciphertext: vec![0_u8; 32],
            size_bytes: 32,
            created_at_utc: String::new(),
        };
        let poisoned = apply_offline_envelopes(&mut engine, &[poison], &lookup, &mut prekeys, "2026-12", now);
        assert_eq!(poisoned.acked_ids, vec!["poison".to_string()]);
        assert_eq!(poisoned.poison_ids, vec!["poison".to_string()]);
    }

    #[test]
    fn sync_coordinator_single_flight_bounded_parallel_and_jitter() {
        let mut coordinator = ChatSyncCoordinator::new("2026-12");
        let first = coordinator.on_trigger(SyncTrigger::PeerJoined("a".into()), 1000, 0).unwrap();
        assert_eq!(first.due_ms, 1500);
        assert!(coordinator.on_trigger(SyncTrigger::EnvelopeAvailable("a".into()), 1000, 10).is_none());
        let second = coordinator.on_trigger(SyncTrigger::PeerJoined("b".into()), 1000, 100).unwrap();
        let third = coordinator.on_trigger(SyncTrigger::PeerJoined("c".into()), 1000, 200).unwrap();
        assert!(coordinator.on_trigger(SyncTrigger::PeerJoined("d".into()), 1000, 300).is_none());
        assert_eq!(coordinator.inflight_count(), 3);
        let next = coordinator.complete(&first, 2000).unwrap();
        assert_eq!(next.peer.as_deref(), Some("d"));
        assert!(next.due_ms >= 2500 && next.due_ms <= 4500);
        assert!(coordinator.on_trigger(SyncTrigger::SessionReady, 0, 0).is_some());
        assert_eq!(coordinator.on_trigger(SyncTrigger::EpochChanged("2027-01".into()), 3000, 0).unwrap().epoch, "2027-01");
        assert!(coordinator.on_trigger(SyncTrigger::EpochChanged("2026-11".into()), 3000, 0).is_some());
        let _ = (second, third);
    }

    #[test]
    fn outbox_items_include_tombstones_clear_and_pending_messages_only() {
        let alice = ChatIdentity::generate();
        let store = ChatStore::open_with_epoch(std::path::Path::new(":memory:"), "2026-12").unwrap();
        let now = 1_797_292_800_000;
        let message = ChatMessage {
            id: "pending-message".into(),
            owner_id: "alice".into(),
            conversation_id: "bob".into(),
            sender_id: "alice".into(),
            target_id: "bob".into(),
            kind: "text".into(),
            text: "hello".into(),
            created_at: now,
            sequence: 2,
            delivery: "pending".into(),
            file: None,
        };
        store.save(&message, now).unwrap();
        let mut delivered = message.clone();
        delivered.id = "already-sent".into();
        delivered.sequence = 1;
        delivered.delivery = "sent".into();
        store.save(&delivered, now).unwrap();
        store.store_deletion("alice", "bob", "gone-message", false).unwrap();
        store.store_file_deletion("alice", "bob", "gone-file", false, now).unwrap();
        store.set_cleared_through_seq("alice", "bob", 1).unwrap();
        let mut engine = ChatEngine::new("alice".into(), alice, store);
        engine.set_friends(["bob".into()]);
        let items = offline_outbox_items(&engine, "bob", now).unwrap();
        assert!(items.iter().any(|item| item.kind == "message" && item.message_id.as_deref() == Some("pending-message")));
        assert!(items.iter().any(|item| item.kind == "message-delete"));
        assert!(items.iter().any(|item| item.kind == "file-delete"));
        assert!(items.iter().any(|item| item.kind == "clear"));
        assert!(!items.iter().any(|item| item.message_id.as_deref() == Some("already-sent")));
        assert!(items.iter().all(|item| item.envelope_id.len() <= 128));
    }
}
