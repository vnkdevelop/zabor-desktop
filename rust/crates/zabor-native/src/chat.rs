use crate::chat_crypto::{self, ChatIdentity};
use crate::chat_store::{ChatMessage, ChatStore};
use crate::files::{
    AppendedIncoming, BegunIncoming, ChunkHeader, FileBroker, FileError, FileInfo, FileRevocations,
    FlushedIncoming, IncomingAppend, IncomingBegin, IncomingFlush,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Weak,
};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

#[derive(Debug, thiserror::Error)]
pub enum ChatError {
    #[error("chat storage is unavailable")]
    Storage,
    #[error("chat packet is invalid")]
    Packet,
    #[error("peer key does not match the trusted identity")]
    Identity,
    #[error("chat epoch does not match current epoch")]
    EpochMismatch,
    #[error("chat protocol version is incompatible")]
    ProtocolIncompatible,
    #[error("offline chat queue is full")]
    OfflineQueueFull,
    #[error("offline chat recipient is unsupported")]
    OfflineRecipientUnsupported,
}

impl ChatError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Storage => "storage_corrupt",
            Self::Packet => "protocol_incompatible",
            Self::Identity => "key_changed",
            Self::EpochMismatch => "epoch_mismatch",
            Self::ProtocolIncompatible => "protocol_incompatible",
            Self::OfflineQueueFull => "offline_queue_full",
            Self::OfflineRecipientUnsupported => "offline_recipient_unsupported",
        }
    }
}

pub fn decode_legacy_v1_packet(serialized: &str) -> Result<Value, ChatError> {
    static LEGACY_PACKET_LOGGED: AtomicBool = AtomicBool::new(false);
    let packet: Value = serde_json::from_str(serialized).map_err(|_| ChatError::Packet)?;
    if packet["version"] != 1 {
        return Err(ChatError::ProtocolIncompatible);
    }
    if !LEGACY_PACKET_LOGGED.swap(true, Ordering::Relaxed) {
        crate::flight_recorder::global().record(
            crate::flight_recorder::DiagnosticEventKind::Chat,
            "legacy_v1_packet",
            "decoded",
        );
    }
    Ok(packet)
}

pub struct OutboundPacket {
    pub peer: String,
    pub payload: String,
    pub direct: Option<String>,
}

struct Download {
    original: DownloadTicket,
    metadata: Value,
    registered: Value,
    transfer: Option<String>,
    opening: bool,
    flushing: bool,
    writing: bool,
    touched: i64,
}

#[derive(Clone)]
pub struct DownloadTicket(Arc<DownloadOperation>);

struct DownloadOperation {
    engine: Arc<()>,
    owner: String,
    peer: String,
    id: String,
    stop: CancellationToken,
    aborted: AtomicBool,
    progress_finished: AtomicBool,
}

#[derive(Clone)]
pub struct FileProgressReceipt {
    original: Weak<DownloadOperation>,
    owner: String,
    peer: String,
    id: String,
    progress: f64,
}

impl std::fmt::Debug for FileProgressReceipt {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("FileProgressReceipt")
    }
}

impl PartialEq for FileProgressReceipt {
    fn eq(&self, other: &Self) -> bool {
        self.same_download(other) && self.progress == other.progress
    }
}

impl FileProgressReceipt {
    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn peer(&self) -> &str {
        &self.peer
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn progress(&self) -> f64 {
        self.progress
    }

    pub fn current(&self) -> bool {
        self.original.upgrade().is_some_and(|original| {
            !original.stop.is_cancelled() && !original.progress_finished.load(Ordering::Acquire)
        })
    }

    pub fn same_download(&self, other: &Self) -> bool {
        Weak::ptr_eq(&self.original, &other.original)
    }
}

#[derive(Clone)]
pub struct FileDownloadCompletion {
    pub(crate) original: DownloadTicket,
    pub(crate) stored_name: String,
}

pub type FileReceiveResult = ((String, f32, bool), Option<FileDownloadCompletion>);

pub(crate) struct FileFlush {
    original: DownloadTicket,
    header: ChunkHeader,
    incoming: IncomingFlush,
}

pub(crate) struct FileFlushed {
    original: DownloadTicket,
    header: ChunkHeader,
    result: Result<FlushedIncoming, FileError>,
}

pub(crate) struct FileAppend {
    original: DownloadTicket,
    header: ChunkHeader,
    incoming: IncomingAppend,
}

pub(crate) struct FileAppended {
    original: DownloadTicket,
    header: ChunkHeader,
    result: Result<AppendedIncoming, FileError>,
}

pub(crate) struct FileBegin {
    original: DownloadTicket,
    header: ChunkHeader,
    incoming: IncomingBegin,
}

pub(crate) struct FileBegun {
    original: DownloadTicket,
    header: ChunkHeader,
    result: Result<BegunIncoming, FileError>,
}

impl FileBegin {
    pub(crate) fn original(&self) -> &DownloadTicket {
        &self.original
    }

    pub(crate) fn reservation(&self) -> crate::files::IncomingReservation {
        self.incoming.reservation()
    }

    pub(crate) fn finish(self, accept: impl Fn() -> bool) -> FileBegun {
        let result = self.incoming.finish(|| self.original.alive() && accept());
        FileBegun {
            original: self.original,
            header: self.header,
            result,
        }
    }
}

impl FileAppend {
    pub(crate) fn original(&self) -> &DownloadTicket {
        &self.original
    }

    pub(crate) fn reservation(&self) -> crate::files::IncomingReservation {
        self.incoming.reservation()
    }

    pub(crate) fn finish(self, accept: impl Fn() -> bool) -> FileAppended {
        let result = self.incoming.finish(|| self.original.alive() && accept());
        FileAppended {
            original: self.original,
            header: self.header,
            result,
        }
    }
}

impl FileFlush {
    pub(crate) fn original(&self) -> &DownloadTicket {
        &self.original
    }

    pub(crate) fn reservation(&self) -> crate::files::IncomingReservation {
        self.incoming.reservation()
    }

    pub(crate) fn finish(self, accept: impl Fn() -> bool) -> FileFlushed {
        let result = self.incoming.finish(|| self.original.alive() && accept());
        FileFlushed {
            original: self.original,
            header: self.header,
            result,
        }
    }
}

impl DownloadTicket {
    pub fn peer(&self) -> &str {
        &self.0.peer
    }

    pub fn id(&self) -> &str {
        &self.0.id
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn cancel(&self) {
        self.0.stop.cancel();
    }

    pub(crate) fn alive(&self) -> bool {
        !self.0.stop.is_cancelled()
    }

    pub(crate) fn belongs_to(&self, engine: &ChatEngine) -> bool {
        self.alive()
            && Arc::ptr_eq(&self.0.engine, &engine.original)
            && engine.is_friend(self.peer())
    }

    pub(crate) fn active_in(&self, engine: &ChatEngine) -> bool {
        self.belongs_to(engine)
            && engine
                .downloads
                .get(&(self.0.peer.clone(), self.0.id.clone()))
                .is_some_and(|download| self.same(&download.original))
    }

    fn retained_in(&self, engine: &ChatEngine) -> bool {
        Arc::ptr_eq(&self.0.engine, &engine.original)
            && engine.is_friend(self.peer())
            && engine.download_operations.iter().any(|original| {
                original
                    .upgrade()
                    .is_some_and(|original| Arc::ptr_eq(&original, &self.0))
            })
            && engine
                .downloads
                .get(&(self.peer().into(), self.id().into()))
                .is_none_or(|download| self.same(&download.original))
    }
}

pub struct FriendRevocations {
    owner: String,
    original: Arc<()>,
    files: Option<FileRevocations>,
    downloads: Vec<(String, String, Download)>,
}

pub struct ChatEngine {
    owner: String,
    original: Arc<()>,
    lifetime: CancellationToken,
    identity: ChatIdentity,
    store: ChatStore,
    epoch: String,
    friends: BTreeSet<String>,
    keys: BTreeMap<String, Zeroizing<[u8; 32]>>,
    key_changes: BTreeMap<String, (String, String, String)>,
    read_sent: BTreeMap<String, i64>,
    files: Option<FileBroker>,
    file_requests: Vec<(String, String)>,
    file_cancels: Vec<(String, String)>,
    downloads: BTreeMap<(String, String), Download>,
    download_operations: Vec<Weak<DownloadOperation>>,
    #[cfg(test)]
    pub(crate) flushed_metadata_hold: Option<Box<dyn FnOnce() + Send>>,
    #[cfg(test)]
    pub(crate) flushed_metadata_written_hold: Option<Box<dyn FnOnce() + Send>>,
    #[cfg(all(feature = "native-media", debug_assertions))]
    file_trace: Option<Arc<crate::file_trace::FileTrace>>,
}

impl ChatEngine {
    pub fn new(owner: String, identity: ChatIdentity, store: ChatStore) -> Self {
        Self {
            owner,
            original: Arc::new(()),
            lifetime: CancellationToken::new(),
            identity,
            store,
            epoch: String::new(),
            friends: BTreeSet::new(),
            keys: BTreeMap::new(),
            key_changes: BTreeMap::new(),
            read_sent: BTreeMap::new(),
            files: None,
            file_requests: Vec::new(),
            file_cancels: Vec::new(),
            downloads: BTreeMap::new(),
            download_operations: Vec::new(),
            #[cfg(test)]
            flushed_metadata_hold: None,
            #[cfg(test)]
            flushed_metadata_written_hold: None,
            #[cfg(all(feature = "native-media", debug_assertions))]
            file_trace: None,
        }
    }

    #[cfg(all(feature = "native-media", debug_assertions))]
    pub(crate) fn with_file_trace(mut self, trace: Arc<crate::file_trace::FileTrace>) -> Self {
        self.file_trace = Some(trace);
        self
    }

    pub fn set_friends(&mut self, friends: impl IntoIterator<Item = String>) {
        let revoked = self.replace_friends(friends);
        let _ = self.finish_friend_revocations(revoked);
    }

    pub fn set_epoch(&mut self, epoch: impl Into<String>) {
        let epoch = epoch.into();
        if crate::chat_store::valid_epoch_name(&epoch) {
            self.epoch = epoch;
        }
    }

    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    pub fn store(&self) -> &ChatStore {
        &self.store
    }

    pub fn identity(&self) -> &ChatIdentity {
        &self.identity
    }

    pub fn identity_fingerprint(&self) -> Result<String, ChatError> {
        let public = self.identity.public_key().map_err(|_| ChatError::Identity)?;
        Ok(crate::chat_crypto::canonical_public_jwk(&public)
            .and_then(|jwk| crate::chat_crypto::fingerprint_hex(&jwk).map(|fingerprint| fingerprint.0))
            .map_err(|_| ChatError::Identity)?)
    }

    pub fn key_fingerprint(&self, peer: &str) -> Result<Option<String>, ChatError> {
        self.store
            .trusted_fingerprint(&self.owner, peer)
            .map_err(|_| ChatError::Storage)
    }

    pub fn key_public_jwk(&self, peer: &str) -> Result<Option<String>, ChatError> {
        self.store
            .trusted_public_key(&self.owner, peer)
            .map_err(|_| ChatError::Storage)
    }

    pub fn accept_peer_bundle(&self, peer: &str, fingerprint: &str, public_jwk: &str) -> Result<bool, ChatError> {
        self.store
            .accept_peer_bundle(&self.owner, peer, fingerprint, public_jwk)
            .map_err(|_| ChatError::Storage)
    }

    pub fn mark_key_changed(&mut self, peer: &str, previous: String, pending: String, public_jwk: String) {
        self.key_changes.insert(peer.to_string(), (previous, pending, public_jwk));
    }

    pub fn key_change(&self, peer: &str) -> Option<(&str, &str)> {
        self.key_changes
            .get(peer)
            .map(|(previous, pending, _)| (previous.as_str(), pending.as_str()))
    }

    pub fn key_changed(&self, peer: &str) -> bool {
        self.key_changes.contains_key(peer)
    }

    pub fn ensure_peer_key_from_store(&mut self, peer: &str) -> bool {
        if self.keys.contains_key(peer) {
            return true;
        }
        if !self.is_friend(peer) || self.key_changed(peer) {
            return false;
        }
        let Ok(Some(jwk)) = self.store.trusted_public_key(&self.owner, peer) else {
            return false;
        };
        let Ok(value) = serde_json::from_str::<Value>(&jwk) else {
            return false;
        };
        let Ok(key) = self.identity.derive(&value) else {
            return false;
        };
        self.keys.insert(peer.into(), key);
        true
    }

    pub fn confirm_key_change(&mut self, peer: &str) -> Result<(), ChatError> {
        let Some((_, pending, public_jwk)) = self.key_changes.remove(peer) else {
            return Ok(());
        };
        self.store
            .replace_peer_bundle(&self.owner, peer, &pending, &public_jwk)
            .map_err(|_| ChatError::Storage)?;
        self.keys.remove(peer);
        let _ = self.ensure_peer_key_from_store(peer);
        Ok(())
    }

    pub fn mark_offline_sent(&self, peer: &str, id: &str, now: i64) -> Result<(), ChatError> {
        let Some(message) = self
            .store
            .message(&self.owner, peer, id, now)
            .map_err(|_| ChatError::Storage)?
        else {
            return Ok(());
        };
        if message.sender_id == self.owner && message.delivery == "pending" {
            self.store
                .set_delivery(&self.owner, peer, id, "sent", now)
                .map_err(|_| ChatError::Storage)?;
        }
        Ok(())
    }

    pub fn apply_offline_packet(
        &mut self,
        peer: &str,
        packet: Value,
        now: i64,
    ) -> Result<(), ChatError> {
        self.apply_offline_packet_with_replies(peer, packet, now)
            .map(|_| ())
    }

    pub fn apply_offline_packet_with_replies(
        &mut self,
        peer: &str,
        packet: Value,
        now: i64,
    ) -> Result<Vec<OutboundPacket>, ChatError> {
        self.ensure_friend(peer)?;
        if !self.message_epoch_allowed(&packet) {
            return Err(ChatError::EpochMismatch);
        }
        match packet["type"].as_str() {
            Some("message") if !self.message_epoch_allowed(&packet["message"]) => return Err(ChatError::EpochMismatch),
            Some("sync-messages") => {
                if let Some(items) = packet["messages"].as_array() {
                    if items.iter().any(|item| !self.message_epoch_allowed(item)) {
                        return Err(ChatError::EpochMismatch);
                    }
                }
            }
            Some(_) => {}
            None => return Err(ChatError::Packet),
        }
        let _ = self.ensure_peer_key_from_store(peer);
        self.control(peer, packet, now)
    }

    pub fn message_epoch_allowed(&self, raw: &Value) -> bool {
        if self.epoch.is_empty() {
            return true;
        }
        if let Some(epoch) = raw["epoch"].as_str() {
            return epoch == self.epoch;
        }
        match raw["type"].as_str() {
            Some("message") => self.message_epoch_allowed(&raw["message"]),
            Some("sync-messages") => raw["messages"].as_array().is_some_and(|items| items.iter().all(|item| self.message_epoch_allowed(item))),
            Some(_) => true,
            None => raw
                .get("createdAt")
                .and_then(Value::as_i64)
                .is_some_and(|created| crate::chat_store::epoch_for_timestamp_ms(created) == self.epoch),
        }
    }

    pub fn replace_friends(
        &mut self,
        friends: impl IntoIterator<Item = String>,
    ) -> FriendRevocations {
        self.friends = friends.into_iter().collect();
        self.keys.retain(|peer, _| self.friends.contains(peer));
        self.read_sent.retain(|peer, _| self.friends.contains(peer));
        let friend_ids: Vec<String> = self.friends.iter().cloned().collect();
        for peer in friend_ids {
            let _ = self.ensure_peer_key_from_store(&peer);
        }
        self.download_operations.retain(|original| {
            let Some(original) = original.upgrade() else {
                return false;
            };
            if !self.friends.contains(&original.peer) {
                original.stop.cancel();
            }
            !original.stop.is_cancelled()
        });
        let revoked: Vec<_> = self
            .downloads
            .keys()
            .filter(|(peer, _)| !self.friends.contains(peer))
            .cloned()
            .collect();
        let downloads = revoked
            .into_iter()
            .filter_map(|(peer, id)| {
                self.downloads
                    .remove(&(peer.clone(), id.clone()))
                    .map(|download| {
                        download.original.cancel();
                        (peer, id, download)
                    })
            })
            .collect();
        self.file_requests
            .retain(|(peer, _)| self.friends.contains(peer));
        let files = self
            .files
            .as_mut()
            .map(|files| files.revoke_peers(&self.friends));
        FriendRevocations {
            owner: self.owner.clone(),
            original: self.original.clone(),
            files,
            downloads,
        }
    }

    pub fn finish_friend_revocations(
        &mut self,
        revoked: FriendRevocations,
    ) -> Result<(), ChatError> {
        if revoked.owner != self.owner || !Arc::ptr_eq(&revoked.original, &self.original) {
            return Err(ChatError::Packet);
        }
        if let Some(files) = revoked.files {
            files.finish();
        }
        let mut failed = false;
        for (peer, id, mut download) in revoked.downloads {
            if self.downloads.contains_key(&(peer.clone(), id.clone())) {
                continue;
            }
            download.metadata["transferState"] = json!("failed");
            download.metadata["progress"] = json!(0);
            if self
                .store
                .set_file_if(
                    &self.owner,
                    &peer,
                    &id,
                    &download.registered,
                    &download.metadata,
                    download.touched,
                )
                .is_err()
            {
                failed = true;
            }
        }
        if failed {
            Err(ChatError::Storage)
        } else {
            Ok(())
        }
    }

    pub fn set_file_root(&mut self, path: &Path) -> Result<(), ChatError> {
        if self.files.is_some() {
            return Err(ChatError::Storage);
        }
        let files = FileBroker::new(path).map_err(|_| ChatError::Storage)?;
        files.recover_partials().map_err(|_| ChatError::Storage)?;
        self.store
            .recover_transfers(&self.owner)
            .map_err(|_| ChatError::Storage)?;
        self.files = Some(files);
        Ok(())
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    pub fn is_friend(&self, peer: &str) -> bool {
        self.friends.contains(peer)
    }

    pub fn saved_file(
        &self,
        peer: &str,
        id: &str,
        stored: &str,
        path: &Path,
        now: i64,
    ) -> Result<(), ChatError> {
        self.ensure_friend(peer)?;
        if !self
            .store
            .set_saved_path(&self.owner, peer, id, stored, path, now)
            .map_err(|_| ChatError::Storage)?
        {
            return Err(ChatError::Packet);
        }
        Ok(())
    }

    pub fn saved_path(
        &self,
        peer: &str,
        id: &str,
        now: i64,
    ) -> Result<Option<std::path::PathBuf>, ChatError> {
        self.ensure_friend(peer)?;
        Ok(self
            .store
            .message(&self.owner, peer, id, now)
            .map_err(|_| ChatError::Storage)?
            .and_then(|message| message.file)
            .and_then(|file| file["savedPath"].as_str().map(std::path::PathBuf::from)))
    }

    pub fn forget_saved_path(&mut self, peer: &str, id: &str, now: i64) -> Result<(), ChatError> {
        self.ensure_friend(peer)?;
        let key = (peer.into(), id.into());
        let expected = if let Some(download) = self.downloads.get(&key) {
            Some(download.registered.clone())
        } else {
            self.store
                .message(&self.owner, peer, id, now)
                .map_err(|_| ChatError::Storage)?
                .and_then(|message| message.file)
        };
        if let Some(expected) = expected {
            let mut file = expected.clone();
            file["savedPath"] = Value::Null;
            if !self
                .store
                .set_file_if(&self.owner, peer, id, &expected, &file, now)
                .map_err(|_| ChatError::Storage)?
            {
                return Ok(());
            }
            if let Some(download) = self.downloads.get_mut(&key) {
                download.registered = file;
                download.metadata["savedPath"] = Value::Null;
            }
        }
        Ok(())
    }

    pub fn file_broker(&self) -> Result<&FileBroker, ChatError> {
        self.files.as_ref().ok_or(ChatError::Storage)
    }

    pub fn send_file(
        &self,
        peer: &str,
        file: FileInfo,
        now: i64,
    ) -> Result<Vec<OutboundPacket>, ChatError> {
        self.ensure_friend(peer)?;
        if self.key_changed(peer) {
            return Err(ChatError::Identity);
        }
        let id = crate::files::random_id().map_err(|_| ChatError::Storage)?;
        let sequence = self
            .messages(peer, now)?
            .iter()
            .map(|message| message.sequence)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .filter(|sequence| *sequence <= 9_007_199_254_740_991)
            .ok_or(ChatError::Packet)?;
        let mut message = ChatMessage {
            id,
            owner_id: self.owner.clone(),
            conversation_id: peer.into(),
            sender_id: self.owner.clone(),
            target_id: peer.into(),
            kind: "file".into(),
            text: String::new(),
            created_at: now,
            sequence,
            delivery: "pending".into(),
            file: Some(
                json!({"name":file.name,"size":file.size,"sha256":file.sha256,"storedName":file.stored_name,"savedPath":null,"sourceAvailable":true,"transferState":"available","progress":0}),
            ),
        };
        let packet = if self.keys.contains_key(peer) {
            let packet = self.secure(
                peer,
                json!({"type":"message","message":wire_message(&message)}),
            )?;
            message.delivery = "sent".into();
            packet
        } else {
            self.key_packet(peer, false)?
        };
        if !self
            .store
            .save(&message, now)
            .map_err(|_| ChatError::Storage)?
        {
            return Err(ChatError::Storage);
        }
        Ok(vec![packet])
    }

    pub fn send_file_for_delivery(
        &mut self,
        peer: &str,
        file: FileInfo,
        now: i64,
        peer_online: bool,
    ) -> Result<Vec<OutboundPacket>, ChatError> {
        self.ensure_friend(peer)?;
        if self.key_changed(peer) {
            return Err(ChatError::Identity);
        }
        let _ = self.ensure_peer_key_from_store(peer);
        if !peer_online {
            let id = crate::files::random_id().map_err(|_| ChatError::Storage)?;
            let sequence = self
                .messages(peer, now)?
                .iter()
                .map(|message| message.sequence)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .filter(|sequence| *sequence <= 9_007_199_254_740_991)
                .ok_or(ChatError::Packet)?;
            let message = ChatMessage {
                id,
                owner_id: self.owner.clone(),
                conversation_id: peer.into(),
                sender_id: self.owner.clone(),
                target_id: peer.into(),
                kind: "file".into(),
                text: String::new(),
                created_at: now,
                sequence,
                delivery: "pending".into(),
                file: Some(
                    json!({"name":file.name,"size":file.size,"sha256":file.sha256,"storedName":file.stored_name,"savedPath":null,"sourceAvailable":true,"transferState":"available","progress":0}),
                ),
            };
            if !self
                .store
                .save(&message, now)
                .map_err(|_| ChatError::Storage)?
            {
                return Err(ChatError::Storage);
            }
            return Ok(Vec::new());
        }
        self.send_file(peer, file, now)
    }

    pub fn request_file(
        &mut self,
        peer: &str,
        id: &str,
        now: i64,
    ) -> Result<OutboundPacket, ChatError> {
        self.request_file_tracked(peer, id, now)
            .map(|(packet, _)| packet)
    }

    pub fn request_file_tracked(
        &mut self,
        peer: &str,
        id: &str,
        now: i64,
    ) -> Result<(OutboundPacket, DownloadTicket), ChatError> {
        self.ensure_friend(peer)?;
        self.download_operations.retain(|original| {
            original
                .upgrade()
                .is_some_and(|original| !original.stop.is_cancelled())
        });
        if self.download_operations.len() >= 32 {
            return Err(ChatError::Packet);
        }
        if self.downloads.len() >= 8 || self.downloads.contains_key(&(peer.into(), id.into())) {
            return Err(ChatError::Packet);
        }
        let message = self
            .store
            .message(&self.owner, peer, id, now)
            .map_err(|_| ChatError::Storage)?
            .ok_or(ChatError::Packet)?;
        if message.sender_id != peer || message.kind != "file" {
            return Err(ChatError::Packet);
        }
        let mut metadata = message.file.ok_or(ChatError::Packet)?;
        let expected = metadata.clone();
        if let Some(name) = metadata["storedName"].as_str() {
            if self.file_broker()?.open_source(name).is_ok() {
                return Err(ChatError::Packet);
            }
            metadata["storedName"] = Value::Null;
            metadata["sourceAvailable"] = json!(false);
        }
        let _ = self.ensure_peer_key_from_store(peer);
        #[cfg(feature = "native-media")]
        let packet = self.secure(peer, json!({"type":"file-request","messageId":id,"receiveCredit":1}))?;
        #[cfg(not(feature = "native-media"))]
        let packet = self.secure(peer, json!({"type":"file-request","messageId":id}))?;
        if let Some(metadata) = metadata.as_object_mut() { metadata.remove("failureReason"); }
        metadata["transferState"] = json!("transferring");
        metadata["progress"] = json!(0);
        if !self
            .store
            .set_file_if(&self.owner, peer, id, &expected, &metadata, now)
            .map_err(|_| ChatError::Storage)?
        {
            return Err(ChatError::Packet);
        }
        let original = DownloadTicket(Arc::new(DownloadOperation {
            engine: self.original.clone(),
            owner: self.owner.clone(),
            peer: peer.into(),
            id: id.into(),
            stop: self.lifetime.child_token(),
            aborted: AtomicBool::new(false),
            progress_finished: AtomicBool::new(false),
        }));
        self.download_operations.push(Arc::downgrade(&original.0));
        self.downloads.insert(
            (peer.into(), id.into()),
            Download {
                original: original.clone(),
                registered: metadata.clone(),
                metadata,
                transfer: None,
                opening: false,
                flushing: false,
                writing: false,
                touched: now,
            },
        );
        Ok((packet, original))
    }

    pub fn take_file_requests(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.file_requests)
    }

    pub fn has_file_requests(&self) -> bool {
        !self.file_requests.is_empty()
    }

    pub fn file_request_peers(&self) -> Vec<String> {
        let mut peers = BTreeSet::new();
        for (peer, _) in &self.file_requests {
            peers.insert(peer.clone());
        }
        peers.into_iter().collect()
    }

    pub fn file_progress(&self, peer: &str, id: &str) -> Option<FileProgressReceipt> {
        let download = self.downloads.get(&(peer.into(), id.into()))?;
        if !download.original.active_in(self)
            || download.metadata["transferState"].as_str() != Some("transferring")
        {
            return None;
        }
        let progress = download.metadata["progress"]
            .as_f64()
            .filter(|value| value.is_finite() && (0.0..=1.0).contains(value))?;
        let receipt = FileProgressReceipt {
            original: Arc::downgrade(&download.original.0),
            owner: download.original.0.owner.clone(),
            peer: peer.into(),
            id: id.into(),
            progress,
        };
        receipt.current().then_some(receipt)
    }
    pub fn take_file_cancels(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.file_cancels)
    }

    pub fn cancel_file(
        &mut self,
        peer: &str,
        id: &str,
        now: i64,
    ) -> Result<OutboundPacket, ChatError> {
        self.ensure_friend(peer)?;
        self.finish_download(peer, id, "missing", now)?;
        self.secure(peer, json!({"type":"file-cancel","messageId":id}))
    }

    pub fn cancel_file_tracked(
        &mut self,
        original: &DownloadTicket,
        now: i64,
    ) -> Result<Option<OutboundPacket>, ChatError> {
        if Arc::ptr_eq(&original.0.engine, &self.original)
            && self.is_friend(original.peer())
            && original.0.aborted.load(Ordering::Acquire)
            && !self
                .downloads
                .contains_key(&(original.peer().into(), original.id().into()))
            && !self.download_operations.iter().any(|candidate| {
                candidate.upgrade().is_some_and(|candidate| {
                    candidate.peer == original.peer()
                        && candidate.id == original.id()
                        && !Arc::ptr_eq(&candidate, &original.0)
                })
            })
        {
            return Ok(None);
        }
        if !original.retained_in(self) {
            return Err(ChatError::Packet);
        }
        if self
            .saved_path(original.peer(), original.id(), now)?
            .is_some()
        {
            return Ok(None);
        }
        self.cancel_file(original.peer(), original.id(), now)
            .map(Some)
    }

    fn finish_download(
        &mut self,
        peer: &str,
        id: &str,
        state: &str,
        now: i64,
    ) -> Result<(), ChatError> {
        self.download_operations.retain(|original| {
            let Some(original) = original.upgrade() else {
                return false;
            };
            if original.peer == peer && original.id == id {
                original.stop.cancel();
            }
            !original.stop.is_cancelled()
        });
        if let Some(files) = self.files.as_mut() {
            files.abort_message(peer, id);
        }
        if let Some(mut download) = self.downloads.remove(&(peer.into(), id.into())) {
            download.original.cancel();
            download.metadata["transferState"] = json!(state);
            download.metadata["progress"] = json!(0);
            let stored = self
                .store
                .set_file_if(
                    &self.owner,
                    peer,
                    id,
                    &download.registered,
                    &download.metadata,
                    now.max(download.touched),
                )
                .map_err(|_| ChatError::Storage)?;
            if stored {
                download.original.0.aborted.store(true, Ordering::Release);
            }
        }
        Ok(())
    }

    pub fn mark_peer_files_unavailable(
        &self,
        peer: &str,
        now: i64,
    ) -> Result<usize, ChatError> {
        self.ensure_friend(peer)?;
        self.store
            .mark_peer_files_unavailable(&self.owner, peer, now)
            .map_err(|_| ChatError::Storage)
    }

    pub fn restore_peer_files_available(&self, peer: &str) -> Result<usize, ChatError> {
        self.ensure_friend(peer)?;
        self.store
            .restore_peer_files_available(&self.owner, peer)
            .map_err(|_| ChatError::Storage)
    }

    pub fn fail_downloads(&mut self, peer: Option<&str>, now: i64) -> Vec<OutboundPacket> {
        let pending: Vec<_> = self
            .downloads
            .keys()
            .filter(|(id, _)| peer.is_none_or(|peer| peer == id))
            .cloned()
            .collect();
        let mut packets = Vec::new();
        for (peer, id) in pending {
            let _ = self.finish_download(&peer, &id, "failed", now);
            if let Ok(packet) = self.secure(&peer, json!({"type":"file-cancel","messageId":id})) {
                packets.push(packet);
            }
        }
        packets
    }

    pub fn has_downloads(&self) -> bool {
        !self.downloads.is_empty()
    }
    pub fn is_downloading(&self, peer: &str, id: &str) -> bool {
        self.downloads.contains_key(&(peer.into(), id.into()))
    }

    pub fn active_downloads_count(&self) -> usize {
        self.downloads.len()
    }

    pub fn pending_auto_cache_images(
        &self,
        peer: &str,
        now: i64,
        max_bytes: u64,
    ) -> Result<Vec<String>, ChatError> {
        self.ensure_friend(peer)?;
        if self.key_changed(peer) || !self.peer_ready(peer) {
            return Ok(Vec::new());
        }
        let messages = self.messages_bounded(peer, now, 128)?;
        let mut ids = Vec::new();
        for message in messages.into_iter().rev() {
            if message.sender_id != peer || message.kind != "file" {
                continue;
            }
            if self.is_downloading(peer, &message.id) {
                continue;
            }
            let Some(file) = message.file.as_ref() else {
                continue;
            };
            if !file["storedName"].is_null() {
                continue;
            }
            if file["transferState"].as_str() != Some("missing") {
                continue;
            }
            if file["cacheCleared"].as_bool() == Some(true) {
                continue;
            }
            let Some(size) = file["size"].as_u64() else {
                continue;
            };
            if size == 0 || size > max_bytes {
                continue;
            }
            let Some(name) = file["name"].as_str() else {
                continue;
            };
            let is_image = matches!(
                name.rsplit_once('.')
                    .map(|(_, ext)| ext.to_ascii_lowercase())
                    .as_deref(),
                Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
            );
            if !is_image {
                continue;
            }
            ids.push(message.id);
            if ids.len() >= 2 {
                break;
            }
        }
        Ok(ids)
    }

    pub fn clear_file(
        &mut self,
        peer: &str,
        id: &str,
        now: i64,
    ) -> Result<Vec<OutboundPacket>, ChatError> {
        self.ensure_friend(peer)?;
        let message = self
            .store
            .message(&self.owner, peer, id, now)
            .map_err(|_| ChatError::Storage)?
            .ok_or(ChatError::Packet)?;
        if message.sender_id == peer {
            self.finish_download(peer, id, "missing", now)?;
            if self.file_cancels.len() < 8 {
                self.file_cancels.push((peer.into(), id.into()));
            }
            let mut file = message.file.ok_or(ChatError::Packet)?;
            if let Some(name) = file["storedName"].as_str() {
                self.file_broker()?
                    .delete(name)
                    .map_err(|_| ChatError::Storage)?;
            }
            file["storedName"] = Value::Null;
            file["sourceAvailable"] = json!(false);
            file["progress"] = json!(0);
            file["transferState"] = json!("missing");
            file["cacheCleared"] = json!(true);
            self.store
                .set_file(&self.owner, peer, id, &file, now)
                .map_err(|_| ChatError::Storage)?;
            return Ok(Vec::new());
        }
        self.finish_download(peer, id, "deleted", now)?;
        if self.file_cancels.len() < 8 {
            self.file_cancels.push((peer.into(), id.into()));
        }
        let mut file = message.file.ok_or(ChatError::Packet)?;
        self.store
            .store_file_deletion(&self.owner, peer, id, false, now)
            .map_err(|_| ChatError::Storage)?;
        if let Some(name) = file["storedName"].as_str() {
            self.file_broker()?
                .delete(name)
                .map_err(|_| ChatError::Storage)?;
        }
        file["storedName"] = Value::Null;
        file["savedPath"] = Value::Null;
        file["sourceAvailable"] = json!(false);
        file["progress"] = json!(0);
        file["transferState"] = json!("deleted");
        self.store
            .set_file(&self.owner, peer, id, &file, now)
            .map_err(|_| ChatError::Storage)?;
        Ok(vec![if self.keys.contains_key(peer) {
            self.secure(peer, json!({"type":"file-delete","messageId":id}))?
        } else {
            self.key_packet(peer, false)?
        }])
    }

    pub fn expire_downloads(&mut self, now: i64) -> Vec<OutboundPacket> {
        let expired: Vec<_> = self
            .downloads
            .iter()
            .filter(|(_, item)| now.saturating_sub(item.touched) >= 30_000)
            .map(|(key, _)| key.clone())
            .collect();
        let mut packets = Vec::new();
        for (peer, id) in expired {
            let _ = self.finish_download(&peer, &id, "failed", now);
            if let Ok(packet) = self.secure(&peer, json!({"type":"file-cancel","messageId":id})) {
                packets.push(packet);
            }
        }
        packets
    }

    pub fn cached_file(
        &self,
        peer: &str,
        id: &str,
        now: i64,
    ) -> Result<(std::fs::File, FileInfo), ChatError> {
        self.ensure_friend(peer)?;
        let message = self
            .store
            .message(&self.owner, peer, id, now)
            .map_err(|_| ChatError::Storage)?
            .ok_or(ChatError::Packet)?;
        let metadata = message.file.ok_or(ChatError::Packet)?;
        Ok((
            self.file_broker()?
                .open_source(metadata["storedName"].as_str().ok_or(ChatError::Packet)?)
                .map_err(|_| ChatError::Storage)?,
            FileInfo {
                name: metadata["name"].as_str().ok_or(ChatError::Packet)?.into(),
                size: metadata["size"].as_u64().ok_or(ChatError::Packet)?,
                sha256: metadata["sha256"].as_str().ok_or(ChatError::Packet)?.into(),
                stored_name: metadata["storedName"]
                    .as_str()
                    .ok_or(ChatError::Packet)?
                    .into(),
            },
        ))
    }

    pub fn unavailable(&self, peer: &str, id: &str) -> Result<OutboundPacket, ChatError> {
        self.secure(peer, json!({"type":"file-unavailable","messageId":id}))
    }

    pub fn transport_unavailable(&self, peer: &str, id: &str) -> Result<OutboundPacket, ChatError> {
        self.secure(peer, json!({"type":"file-unavailable","messageId":id,"reason":"transport-unavailable"}))
    }

    #[cfg(feature = "native-media")]
    pub(crate) fn incompatible_file_protocol(&self, peer: &str, id: &str) -> Result<OutboundPacket, ChatError> {
        self.ensure_friend(peer)?;
        self.secure(peer, json!({"type":"file-unavailable","messageId":id,"reason":"file-protocol-incompatible","receiveCredit":1}))
    }

    #[cfg(feature = "native-media")]
    pub(crate) fn reject_file_protocol(&mut self, peer: &str, now: i64) -> Vec<OutboundPacket> {
        let ids: Vec<_> = self.downloads.keys().filter(|(id, _)| id == peer).map(|(_, id)| id.clone()).collect();
        let mut packets = Vec::new();
        for id in ids {
            if let Some(download) = self.downloads.get_mut(&(peer.into(), id.clone())) {
                download.metadata["failureReason"] = json!("file-protocol-incompatible");
            }
            let _ = self.finish_download(peer, &id, "failed", now);
            if let Ok(packet) = self.secure(peer, json!({"type":"file-cancel","messageId":id,"reason":"file-protocol-incompatible","receiveCredit":1})) { packets.push(packet); }
        }
        packets
    }

    pub fn outgoing_file(
        &self,
        peer: &str,
        id: &str,
        now: i64,
    ) -> Result<(std::fs::File, u64, String), ChatError> {
        self.ensure_friend(peer)?;
        let message = self
            .store
            .message(&self.owner, peer, id, now)
            .map_err(|_| ChatError::Storage)?
            .filter(|message| message.sender_id == self.owner)
            .ok_or(ChatError::Packet)?;
        let metadata = message.file.as_ref().ok_or(ChatError::Packet)?;
        let file = self
            .file_broker()?
            .open_source(metadata["storedName"].as_str().ok_or(ChatError::Packet)?)
            .map_err(|_| ChatError::Storage)?;
        let size = metadata["size"].as_u64().ok_or(ChatError::Packet)?;
        if file.metadata().map_err(|_| ChatError::Storage)?.len() != size {
            return Err(ChatError::Storage);
        }
        Ok((
            file,
            size,
            metadata["sha256"].as_str().ok_or(ChatError::Packet)?.into(),
        ))
    }

    pub fn receive_file(
        &mut self,
        peer: &str,
        frame: &[u8],
        now: i64,
    ) -> Result<(String, f32, bool), ChatError> {
        let (result, completed) = self.receive_file_tracked(peer, frame, now)?;
        if completed.as_ref().is_some_and(|completed| {
            !completed.original.belongs_to(self) || completed.stored_name.is_empty()
        }) {
            return Err(ChatError::Packet);
        }
        Ok(result)
    }

    pub fn receive_file_tracked(
        &mut self,
        peer: &str,
        frame: &[u8],
        now: i64,
    ) -> Result<FileReceiveResult, ChatError> {
        self.ensure_friend(peer)?;
        let (header, bytes) = crate::files::decode_frame(frame).map_err(|_| ChatError::Packet)?;
        self.receive_file_decoded(peer, header, bytes, now, None, None)
    }

    #[cfg(test)]
    pub(crate) fn hold_begin_open(&mut self, hold: Option<Box<dyn FnOnce() + Send>>) {
        if let Some(files) = self.files.as_mut() {
            files.begin_open_hold = hold;
        }
    }

    pub(crate) fn file_flush_original(
        &self,
        peer: &str,
        frame: &[u8],
    ) -> Result<DownloadTicket, ChatError> {
        self.ensure_friend(peer)?;
        let (header, bytes) = crate::files::decode_frame(frame).map_err(|_| ChatError::Packet)?;
        if header.sender_id != peer
            || header.target_id != self.owner
            || header.kind != "file-complete"
            || !bytes.is_empty()
        {
            return Err(ChatError::Packet);
        }
        let key = (peer.to_owned(), header.message_id.clone());
        let download = self.downloads.get(&key).ok_or(ChatError::Packet)?;
        let original = download.original.clone();
        if !original.active_in(self) {
            return Err(ChatError::Packet);
        }
        if download.opening
            || download.flushing
            || download.writing
            || download.transfer.as_deref() != Some(&header.transfer_id)
        {
            return Err(ChatError::Packet);
        }
        Ok(original)
    }

    pub(crate) fn file_append_original(
        &self,
        peer: &str,
        frame: &[u8],
    ) -> Result<DownloadTicket, ChatError> {
        self.ensure_friend(peer)?;
        let (header, bytes) = crate::files::decode_frame(frame).map_err(|_| ChatError::Packet)?;
        if header.sender_id != peer
            || header.target_id != self.owner
            || header.kind != "file-chunk"
            || bytes.is_empty()
        {
            return Err(ChatError::Packet);
        }
        let download = self
            .downloads
            .get(&(peer.into(), header.message_id))
            .ok_or(ChatError::Packet)?;
        if !download.original.active_in(self)
            || download.opening
            || download.flushing
            || download.writing
            || download.transfer.as_deref() != Some(&header.transfer_id)
        {
            return Err(ChatError::Packet);
        }
        Ok(download.original.clone())
    }

    pub(crate) fn file_begin_original(
        &self,
        peer: &str,
        frame: &[u8],
    ) -> Result<DownloadTicket, ChatError> {
        self.ensure_friend(peer)?;
        let (header, bytes) = crate::files::decode_frame(frame).map_err(|_| ChatError::Packet)?;
        if header.sender_id != peer
            || header.target_id != self.owner
            || header.kind != "file-begin"
            || !bytes.is_empty()
        {
            return Err(ChatError::Packet);
        }
        let download = self
            .downloads
            .get(&(peer.into(), header.message_id))
            .ok_or(ChatError::Packet)?;
        if !download.original.active_in(self)
            || download.opening
            || download.flushing
            || download.writing
            || download.transfer.is_some()
        {
            return Err(ChatError::Packet);
        }
        Ok(download.original.clone())
    }

    pub(crate) fn prepare_file_begin(
        &mut self,
        peer: &str,
        frame: &[u8],
    ) -> Result<FileBegin, ChatError> {
        let original = self.file_begin_original(peer, frame)?;
        let (header, _) = crate::files::decode_frame(frame).map_err(|_| ChatError::Packet)?;
        let download = self
            .downloads
            .get_mut(&(peer.into(), header.message_id.clone()))
            .ok_or(ChatError::Packet)?;
        let incoming = self
            .files
            .as_mut()
            .ok_or(ChatError::Storage)?
            .prepare_begin(
                peer,
                &header.message_id,
                &header.transfer_id,
                download.metadata["size"]
                    .as_u64()
                    .ok_or(ChatError::Packet)?,
                download.metadata["sha256"]
                    .as_str()
                    .ok_or(ChatError::Packet)?,
            )
            .map_err(|_| ChatError::Storage)?;
        download.opening = true;
        download.transfer = Some(header.transfer_id.clone());
        Ok(FileBegin {
            original,
            header,
            incoming,
        })
    }

    pub(crate) fn receive_begun_file(
        &mut self,
        begun: FileBegun,
        now: i64,
        accept: impl Fn() -> bool,
    ) -> Result<FileReceiveResult, ChatError> {
        let peer = begun.original.peer().to_owned();
        let key = (peer.clone(), begun.original.id().to_owned());
        if !accept()
            || !begun.original.active_in(self)
            || begun.header.message_id != begun.original.id()
            || self.downloads.get(&key).is_none_or(|download| {
                !download.opening
                    || download.writing
                    || download.flushing
                    || download.transfer.as_deref() != Some(&begun.header.transfer_id)
            })
        {
            return Err(ChatError::Packet);
        }
        let result = begun.result.and_then(|result| {
            self.files.as_mut().ok_or(FileError)?.finish_begin(
                &peer,
                &begun.header.message_id,
                &begun.header.transfer_id,
                result,
            )
        });
        if result.is_err() {
            self.fail_file_flush(&begun.original, now)?;
            return Err(ChatError::Storage);
        }
        let download = self.downloads.get_mut(&key).ok_or(ChatError::Packet)?;
        download.opening = false;
        download.touched = now;
        download.metadata["transferState"] = json!("transferring");
        download.metadata["progress"] = json!(0);
        Ok(((begun.header.message_id, 0.0, false), None))
    }

    pub(crate) fn prepare_file_append(
        &mut self,
        peer: &str,
        mut frame: Vec<u8>,
    ) -> Result<FileAppend, ChatError> {
        let original = self.file_append_original(peer, &frame)?;
        let (header, bytes) = crate::files::decode_frame(&frame).map_err(|_| ChatError::Packet)?;
        let prefix = frame.len() - bytes.len();
        frame.drain(..prefix);
        let incoming = self
            .files
            .as_mut()
            .ok_or(ChatError::Storage)?
            .prepare_append(peer, &header, frame)
            .map_err(|_| ChatError::Storage)?;
        let download = self
            .downloads
            .get_mut(&(peer.into(), header.message_id.clone()))
            .ok_or(ChatError::Packet)?;
        download.writing = true;
        Ok(FileAppend {
            original,
            header,
            incoming,
        })
    }

    pub(crate) fn receive_appended_file(
        &mut self,
        appended: FileAppended,
        now: i64,
        accept: impl Fn() -> bool,
    ) -> Result<FileReceiveResult, ChatError> {
        let peer = appended.original.peer().to_owned();
        let key = (peer.clone(), appended.original.id().to_owned());
        if !accept()
            || !appended.original.active_in(self)
            || appended.header.message_id != appended.original.id()
            || self.downloads.get(&key).is_none_or(|download| {
                !download.writing
                    || download.flushing
                    || download.transfer.as_deref() != Some(&appended.header.transfer_id)
            })
        {
            return Err(ChatError::Packet);
        }
        let progress = appended.result.and_then(|result| {
            self.files.as_mut().ok_or(FileError)?.finish_append(
                &peer,
                &appended.header.message_id,
                &appended.header.transfer_id,
                result,
            )
        });
        let progress = match progress {
            Ok(progress) => progress,
            Err(_) => {
                self.fail_file_flush(&appended.original, now)?;
                return Err(ChatError::Storage);
            }
        };
        let download = self.downloads.get_mut(&key).ok_or(ChatError::Packet)?;
        download.writing = false;
        download.touched = now;
        download.metadata["progress"] = json!(progress);
        Ok(((appended.header.message_id, progress, false), None))
    }

    pub(crate) fn prepare_file_flush(
        &mut self,
        peer: &str,
        frame: &[u8],
    ) -> Result<FileFlush, ChatError> {
        let original = self.file_flush_original(peer, frame)?;
        let (header, _) = crate::files::decode_frame(frame).map_err(|_| ChatError::Packet)?;
        let download = self
            .downloads
            .get_mut(&(peer.to_owned(), header.message_id.clone()))
            .ok_or(ChatError::Packet)?;
        let incoming = self
            .files
            .as_mut()
            .ok_or(ChatError::Storage)?
            .prepare_complete(peer, &header.message_id, &header.transfer_id)
            .map_err(|_| ChatError::Storage)?;
        download.flushing = true;
        Ok(FileFlush {
            original,
            header,
            incoming,
        })
    }

    pub(crate) fn fail_file_flush(
        &mut self,
        original: &DownloadTicket,
        now: i64,
    ) -> Result<(), ChatError> {
        if !original.active_in(self) {
            return Err(ChatError::Packet);
        }
        self.finish_download(original.peer(), original.id(), "failed", now)
    }

    pub(crate) fn receive_flushed_file(
        &mut self,
        flushed: FileFlushed,
        now: i64,
        accept: impl Fn() -> bool,
    ) -> Result<FileReceiveResult, ChatError> {
        if !accept()
            || !flushed.original.active_in(self)
            || flushed.header.message_id != flushed.original.id()
            || self
                .downloads
                .get(&(flushed.original.peer().into(), flushed.original.id().into()))
                .is_none_or(|download| {
                    !download.flushing
                        || download.transfer.as_deref() != Some(&flushed.header.transfer_id)
                })
        {
            return Err(ChatError::Packet);
        }
        let peer = flushed.original.peer().to_owned();
        match flushed.result {
            Ok(result) => self.receive_file_decoded(
                &peer,
                flushed.header,
                &[],
                now,
                Some(result),
                Some(&accept),
            ),
            Err(_) => {
                self.fail_file_flush(&flushed.original, now)?;
                Err(ChatError::Storage)
            }
        }
    }

    fn receive_file_decoded(
        &mut self,
        peer: &str,
        header: ChunkHeader,
        bytes: &[u8],
        now: i64,
        flushed: Option<FlushedIncoming>,
        accept: Option<&dyn Fn() -> bool>,
    ) -> Result<FileReceiveResult, ChatError> {
        self.ensure_friend(peer)?;
        if header.sender_id != peer || header.target_id != self.owner {
            return Err(ChatError::Packet);
        }
        let key = (peer.to_owned(), header.message_id.clone());
        let original = self
            .downloads
            .get(&key)
            .ok_or(ChatError::Packet)?
            .original
            .clone();
        let prepared = flushed.is_some();
        let publication_current =
            || !prepared || (original.alive() && accept.is_none_or(|accept| accept()));
        if !original.active_in(self) {
            self.finish_download(peer, &header.message_id, "missing", now)?;
            return Err(ChatError::Packet);
        }
        let download = self.downloads.get_mut(&key).ok_or(ChatError::Packet)?;
        if download.opening
            || download.writing
            || (download.flushing && flushed.is_none())
            || (header.kind == "file-begin" && download.transfer.is_some())
            || (header.kind != "file-begin"
                && download.transfer.as_deref() != Some(&header.transfer_id))
        {
            return Err(ChatError::Packet);
        }
        let metadata = &mut download.metadata;
        let files = self.files.as_mut().ok_or(ChatError::Storage)?;
        let result = (|| {
            let progress = match header.kind.as_str() {
                "file-begin" => {
                    #[cfg(all(feature = "native-media", debug_assertions))]
                    let _span = self
                        .file_trace
                        .as_ref()
                        .map(|trace| trace.enter(crate::file_trace::Phase::Append));
                    files
                        .begin(
                            peer,
                            &header.message_id,
                            &header.transfer_id,
                            metadata["size"].as_u64().ok_or(ChatError::Packet)?,
                            metadata["sha256"].as_str().ok_or(ChatError::Packet)?,
                        )
                        .map_err(|_| ChatError::Storage)?;
                    metadata["transferState"] = json!("transferring");
                    download.transfer = Some(header.transfer_id.clone());
                    0.0
                }
                "file-chunk" => {
                    #[cfg(all(feature = "native-media", debug_assertions))]
                    let _span = self
                        .file_trace
                        .as_ref()
                        .map(|trace| trace.enter(crate::file_trace::Phase::Append));
                    files
                        .append(peer, &header, bytes)
                        .map_err(|_| ChatError::Storage)?
                }
                "file-complete" => {
                    if !publication_current() {
                        return Err(ChatError::Storage);
                    }
                    let name = {
                        #[cfg(all(feature = "native-media", debug_assertions))]
                        let _span = self
                            .file_trace
                            .as_ref()
                            .map(|trace| trace.enter(crate::file_trace::Phase::CacheFlush));
                        match flushed {
                            Some(flushed) => files.finish_complete(
                                peer,
                                &header.message_id,
                                &header.transfer_id,
                                flushed,
                            ),
                            None => files.complete(peer, &header.message_id, &header.transfer_id),
                        }
                        .map_err(|_| ChatError::Storage)?
                    };
                    let mut completed = metadata.clone();
                    if let Some(map) = completed.as_object_mut() {
                        map.remove("cacheCleared");
                    }
                    completed["storedName"] = json!(name);
                    completed["transferState"] = json!("available");
                    completed["sourceAvailable"] = json!(true);
                    completed["progress"] = json!(1);
                    #[cfg(all(feature = "native-media", debug_assertions))]
                    let _span = self
                        .file_trace
                        .as_ref()
                        .map(|trace| trace.enter(crate::file_trace::Phase::CacheMetadata));
                    #[cfg(test)]
                    if let Some(hold) = self.flushed_metadata_hold.take() {
                        hold();
                    }
                    if !publication_current() {
                        let _ = files.delete(&name);
                        return Err(ChatError::Storage);
                    }
                    if !matches!(
                        self.store.set_file_if(
                            &self.owner,
                            peer,
                            &header.message_id,
                            &download.registered,
                            &completed,
                            now
                        ),
                        Ok(true)
                    ) {
                        let _ = files.delete(&name);
                        return Err(ChatError::Storage);
                    }
                    #[cfg(test)]
                    if let Some(hold) = self.flushed_metadata_written_hold.take() {
                        hold();
                    }
                    if !publication_current() {
                        let _ = self.store.set_file_if(
                            &self.owner,
                            peer,
                            &header.message_id,
                            &completed,
                            &download.registered,
                            now,
                        );
                        let _ = files.delete(&name);
                        return Err(ChatError::Storage);
                    }
                    *metadata = completed;
                    1.0
                }
                _ => return Err(ChatError::Packet),
            };
            metadata["progress"] = json!(progress);
            download.touched = now;
            Ok((
                header.message_id.clone(),
                progress,
                header.kind == "file-complete",
            ))
        })();
        match result {
            Ok(result) => {
                let completion = if result.2 {
                    self.downloads.remove(&key).map(|download| {
                        download
                            .original
                            .0
                            .progress_finished
                            .store(true, Ordering::Release);
                        FileDownloadCompletion {
                            stored_name: download.metadata["storedName"]
                                .as_str()
                                .unwrap_or_default()
                                .into(),
                            original: download.original,
                        }
                    })
                } else {
                    None
                };
                Ok((result, completion))
            }
            Err(error) => {
                let _ = self.finish_download(peer, &header.message_id, "failed", now);
                Err(error)
            }
        }
    }

    pub fn open(&self, peer: &str) -> Result<OutboundPacket, ChatError> {
        self.ensure_friend(peer)?;
        self.key_packet(peer, false)
    }

    pub fn sync_request(&self, peer: &str) -> Result<Option<OutboundPacket>, ChatError> {
        self.ensure_friend(peer)?;
        if self.keys.contains_key(peer) {
            Ok(Some(self.secure(peer, json!({"type":"sync-request"}))?))
        } else {
            Ok(None)
        }
    }

    pub fn unacknowledged_peers(&self, now: i64) -> Result<Vec<String>, ChatError> {
        self.store
            .unacknowledged_peers(&self.owner, now)
            .map_err(|_| ChatError::Storage)
    }

    pub fn pending_deletion_peers(&self, now: i64) -> Result<Vec<String>, ChatError> {
        self.store
            .pending_deletion_peers(&self.owner, now)
            .map_err(|_| ChatError::Storage)
    }

    pub fn pending_deletions(
        &self,
        peer: &str,
        now: i64,
    ) -> Result<Vec<OutboundPacket>, ChatError> {
        self.ensure_friend(peer)?;
        if !self.keys.contains_key(peer) {
            return Ok(Vec::new());
        }
        let message_ids = self
            .store
            .deletions(&self.owner, peer, false)
            .map_err(|_| ChatError::Storage)?;
        let file_ids = self
            .store
            .file_deletions(&self.owner, peer, false, now)
            .map_err(|_| ChatError::Storage)?;
        self.deletion_packet_batches(peer, message_ids, file_ids)
    }

    fn deletion_packet_batches(
        &self,
        peer: &str,
        message_ids: Vec<String>,
        file_ids: Vec<String>,
    ) -> Result<Vec<OutboundPacket>, ChatError> {
        let message_ids: Vec<String> = message_ids
            .into_iter()
            .filter(|id| !id.is_empty() && id.len() <= 128)
            .collect();
        let file_ids: Vec<String> = file_ids
            .into_iter()
            .filter(|id| !id.is_empty() && id.len() <= 128)
            .collect();
        let mut packets = Vec::new();
        let mut message_index = 0;
        let mut file_index = 0;
        while message_index < message_ids.len() || file_index < file_ids.len() {
            let message_end = (message_index + 16).min(message_ids.len());
            let file_end = (file_index + 16).min(file_ids.len());
            packets.push(self.secure(
                peer,
                json!({
                    "type":"sync-deletions",
                    "messageIds": &message_ids[message_index..message_end],
                    "fileIds": &file_ids[file_index..file_end],
                }),
            )?);
            message_index = message_end;
            file_index = file_end;
        }
        Ok(packets)
    }

    fn sync_message_batches(
        &self,
        peer: &str,
        messages: Vec<Value>,
    ) -> Result<Vec<OutboundPacket>, ChatError> {
        let mut packets = Vec::new();
        let mut batch = Vec::new();
        let mut bytes = 0_usize;
        for message in messages {
            let size = serde_json::to_string(&message)
                .map_err(|_| ChatError::Packet)?
                .len();
            if !batch.is_empty() && (batch.len() >= 64 || bytes + size > 24 * 1024) {
                packets.push(self.secure(
                    peer,
                    json!({"type":"sync-messages","messages": std::mem::take(&mut batch)}),
                )?);
                bytes = 0;
            }
            bytes += size;
            batch.push(message);
        }
        if !batch.is_empty() {
            packets.push(self.secure(
                peer,
                json!({"type":"sync-messages","messages": batch}),
            )?);
        }
        Ok(packets)
    }

    pub fn messages(&self, peer: &str, now: i64) -> Result<Vec<ChatMessage>, ChatError> {
        self.ensure_friend(peer)?;
        let mut messages = self
            .store
            .conversation(&self.owner, peer, now)
            .map_err(|_| ChatError::Storage)?;
        for message in &mut messages {
            if let Some(download) = self.downloads.get(&(peer.into(), message.id.clone())) {
                message.file = Some(download.metadata.clone());
            }
        }
        Ok(messages)
    }

    pub fn send_text(
        &self,
        peer: &str,
        text: &str,
        now: i64,
    ) -> Result<Vec<OutboundPacket>, ChatError> {
        self.ensure_friend(peer)?;
        if text.trim().is_empty() || text.encode_utf16().count() > 4000 {
            return Err(ChatError::Packet);
        }
        let mut id = [0_u8; 16];
        getrandom::fill(&mut id).map_err(|_| ChatError::Packet)?;
        let id = id
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let sequence = self
            .messages(peer, now)?
            .iter()
            .map(|message| message.sequence)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .filter(|value| *value <= 9_007_199_254_740_991)
            .ok_or(ChatError::Packet)?;
        let mut message = ChatMessage {
            id,
            owner_id: self.owner.clone(),
            conversation_id: peer.into(),
            sender_id: self.owner.clone(),
            target_id: peer.into(),
            kind: "text".into(),
            text: text.trim().into(),
            created_at: now,
            sequence,
            delivery: "pending".into(),
            file: None,
        };
        self.store
            .save(&message, now)
            .map_err(|_| ChatError::Storage)?;
        if !self.keys.contains_key(peer) {
            return Ok(vec![self.key_packet(peer, false)?]);
        }
        let packet = self.secure(
            peer,
            json!({"type":"message","message":wire_message(&message)}),
        )?;
        message.delivery = "sent".into();
        self.store
            .save(&message, now)
            .map_err(|_| ChatError::Storage)?;
        Ok(vec![packet])
    }

    pub fn messages_bounded(
        &self,
        peer: &str,
        now: i64,
        limit: usize,
    ) -> Result<Vec<ChatMessage>, ChatError> {
        self.ensure_friend(peer)?;
        let mut messages = self
            .store
            .conversation_bounded(&self.owner, peer, now, limit)
            .map_err(|_| ChatError::Storage)?;
        for message in &mut messages {
            if let Some(download) = self.downloads.get(&(peer.into(), message.id.clone())) {
                message.file = Some(download.metadata.clone());
            }
        }
        Ok(messages)
    }

    pub fn peer_ready(&self, peer: &str) -> bool {
        self.is_friend(peer) && self.keys.contains_key(peer)
    }

    pub fn send_text_for_delivery(
        &mut self,
        peer: &str,
        text: &str,
        now: i64,
        peer_online: bool,
    ) -> Result<Vec<OutboundPacket>, ChatError> {
        self.ensure_friend(peer)?;
        if self.key_changed(peer) {
            return Err(ChatError::Identity);
        }
        let _ = self.ensure_peer_key_from_store(peer);
        if !peer_online {
            if text.trim().is_empty() || text.encode_utf16().count() > 4000 {
                return Err(ChatError::Packet);
            }
            let mut id = [0_u8; 16];
            getrandom::fill(&mut id).map_err(|_| ChatError::Packet)?;
            let id = id
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let sequence = self
                .messages(peer, now)?
                .iter()
                .map(|message| message.sequence)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .filter(|value| *value <= 9_007_199_254_740_991)
                .ok_or(ChatError::Packet)?;
            let message = ChatMessage {
                id,
                owner_id: self.owner.clone(),
                conversation_id: peer.into(),
                sender_id: self.owner.clone(),
                target_id: peer.into(),
                kind: "text".into(),
                text: text.trim().into(),
                created_at: now,
                sequence,
                delivery: "pending".into(),
                file: None,
            };
            self.store
                .save(&message, now)
                .map_err(|_| ChatError::Storage)?;
            return Ok(Vec::new());
        }
        self.send_text(peer, text, now)
    }

    pub fn latest_read_sequence(&self, peer: &str, now: i64) -> Result<i64, ChatError> {
        let messages = self.messages(peer, now)?;
        Ok(messages
            .into_iter()
            .filter(|message| message.sender_id == peer && message.delivery == "read")
            .map(|message| message.sequence)
            .max()
            .unwrap_or(0))
    }

    pub fn pending_offline_read_sequence(&self, peer: &str, now: i64) -> Result<Option<i64>, ChatError> {
        let sequence = self.latest_read_sequence(peer, now)?;
        if sequence > 0 && self.read_sent.get(peer).copied().unwrap_or(0) < sequence {
            Ok(Some(sequence))
        } else {
            Ok(None)
        }
    }

    pub fn mark_read_sent(&mut self, peer: &str, sequence: i64) {
        if sequence > 0 {
            let entry = self.read_sent.entry(peer.into()).or_insert(0);
            if sequence > *entry {
                *entry = sequence;
            }
        }
    }

    pub fn clear_read_sent(&mut self, peer: &str) {
        self.read_sent.remove(peer);
    }

    pub fn mark_read(&mut self, peer: &str, now: i64) -> Result<Vec<OutboundPacket>, ChatError> {
        let messages = self.messages(peer, now)?;
        let mut sequence = 0;
        let mut changed = false;
        for message in messages
            .into_iter()
            .filter(|message| message.sender_id == peer)
        {
            sequence = sequence.max(message.sequence);
            if message.delivery != "read" {
                changed |= self
                    .store
                    .set_delivery(&self.owner, peer, &message.id, "read", now)
                    .map_err(|_| ChatError::Storage)?;
            }
        }
        if sequence == 0 {
            return Ok(Vec::new());
        }
        let already_sent = self.read_sent.get(peer).copied().unwrap_or(0) >= sequence;
        if !changed && already_sent {
            return Ok(Vec::new());
        }
        let _ = self.ensure_peer_key_from_store(peer);
        if !self.keys.contains_key(peer) {
            return Ok(Vec::new());
        }
        self.mark_read_sent(peer, sequence);
        Ok(vec![self.secure(
            peer,
            json!({"type":"read-through","sequence":sequence}),
        )?])
    }

    pub fn remove(
        &mut self,
        peer: &str,
        id: &str,
        now: i64,
    ) -> Result<Vec<OutboundPacket>, ChatError> {
        self.ensure_friend(peer)?;
        self.finish_download(peer, id, "missing", now)?;
        self.file_cancels.push((peer.into(), id.into()));
        if let Some(message) = self
            .store
            .message(&self.owner, peer, id, now)
            .map_err(|_| ChatError::Storage)?
        {
            if let Some(name) = message
                .file
                .as_ref()
                .and_then(|file| file["storedName"].as_str())
            {
                self.file_broker()?
                    .delete(name)
                    .map_err(|_| ChatError::Storage)?;
            }
        }
        self.store
            .store_deletion(&self.owner, peer, id, false)
            .map_err(|_| ChatError::Storage)?;
        self.store
            .delete_from_conversation(&self.owner, peer, id)
            .map_err(|_| ChatError::Storage)?;
        if self.keys.contains_key(peer) {
            Ok(vec![self.secure(
                peer,
                json!({"type":"message-delete","messageId":id}),
            )?])
        } else {
            Ok(vec![self.key_packet(peer, false)?])
        }
    }

    pub fn clear_conversation(
        &mut self,
        peer: &str,
        now: i64,
    ) -> Result<Vec<OutboundPacket>, ChatError> {
        self.ensure_friend(peer)?;
        let messages = self
            .store
            .conversation(&self.owner, peer, now)
            .map_err(|_| ChatError::Storage)?;
        if messages.is_empty() {
            return Ok(Vec::new());
        }
        let mut deletion_ids = Vec::with_capacity(messages.len());
        let cleared_through = messages.iter().map(|message| message.sequence).max().unwrap_or(0);
        self.store.set_cleared_through_seq(&self.owner, peer, cleared_through).map_err(|_| ChatError::Storage)?;
        for message in &messages {
            self.finish_download(peer, &message.id, "missing", now)?;
            if let Some(name) = message
                .file
                .as_ref()
                .and_then(|file| file["storedName"].as_str())
            {
                if self.files.is_some() {
                    self.file_broker()?
                        .delete(name)
                        .map_err(|_| ChatError::Storage)?;
                }
            }
            self.file_cancels.push((peer.into(), message.id.clone()));
            self.store
                .store_deletion(&self.owner, peer, &message.id, false)
                .map_err(|_| ChatError::Storage)?;
            self.store
                .delete_from_conversation(&self.owner, peer, &message.id)
                .map_err(|_| ChatError::Storage)?;
            deletion_ids.push(message.id.clone());
        }
        if self.keys.contains_key(peer) {
            let mut packets = vec![self.secure(
                peer,
                json!({"type":"clear","clearedThroughSequence":cleared_through}),
            )?];
            packets.extend(self.deletion_packet_batches(peer, deletion_ids, Vec::new())?);
            Ok(packets)
        } else {
            Ok(vec![self.key_packet(peer, false)?])
        }
    }

    pub fn receive(
        &mut self,
        peer: &str,
        serialized: &str,
        now: i64,
    ) -> Result<Vec<OutboundPacket>, ChatError> {
        self.ensure_friend(peer)?;
        if serialized.len() > 64 * 1024 {
            return Err(ChatError::Packet);
        }
        let packet = decode_legacy_v1_packet(serialized)?;
        self.validate_packet(peer, &packet)?;
        if packet["type"] == "key" {
            let public = &packet["publicKey"];
            let key = self
                .identity
                .derive(public)
                .map_err(|_| ChatError::Identity)?;
            let canonical = chat_crypto::canonical_public_jwk(public)
                .map_err(|_| ChatError::Packet)?;
            let (fingerprint, _) = chat_crypto::fingerprint_hex(&canonical)
                .map_err(|_| ChatError::Packet)?;
            if !self.accept_peer_bundle(peer, &fingerprint, &canonical)? {
                let previous = self.key_fingerprint(peer)?.unwrap_or_default();
                self.mark_key_changed(
                    peer,
                    previous,
                    fingerprint,
                    canonical.to_string(),
                );
                return Err(ChatError::Identity);
            }
            let had_key = self.keys.insert(peer.into(), key).is_some();
            let mut output = Vec::new();
            let reply = packet["reply"] == true;
            if !reply {
                output.push(self.key_packet(peer, true)?);
            }
            if !had_key {
                output.extend(self.pending_deletions(peer, now)?);
            }
            if !reply || !had_key {
                output.push(self.secure(peer, json!({"type":"sync-request"}))?);
            }
            return Ok(output);
        }
        if packet["type"] != "encrypted" {
            return Err(ChatError::Packet);
        }
        let Some(key) = self.keys.get(peer) else {
            return Ok(vec![self.key_packet(peer, false)?]);
        };
        let plaintext =
            chat_crypto::decrypt(key, packet["payload"].as_str().ok_or(ChatError::Packet)?)
                .map_err(|_| ChatError::Packet)?;
        let inner: Value = serde_json::from_str(&plaintext).map_err(|_| ChatError::Packet)?;
        self.validate_packet(peer, &inner)?;
        self.control(peer, inner, now)
    }

    pub fn prune(&mut self, now: i64, files: &Path) -> Result<usize, ChatError> {
        self.store
            .prune(&self.owner, now, files)
            .map_err(|_| ChatError::Storage)
    }

    pub fn receive_direct(
        &mut self,
        peer: &str,
        serialized: &str,
        now: i64,
    ) -> Result<Vec<OutboundPacket>, ChatError> {
        self.ensure_friend(peer)?;
        if serialized.len() > 64 * 1024 {
            return Err(ChatError::Packet);
        }
        let packet = decode_legacy_v1_packet(serialized)?;
        self.validate_packet(peer, &packet)?;
        if packet["type"] == "key" || packet["type"] == "encrypted" {
            return self.receive(peer, serialized, now);
        }
        self.control(peer, packet, now)
    }

    fn accept_message(
        &mut self,
        peer: &str,
        raw: &Value,
        messages: &mut Vec<ChatMessage>,
        now: i64,
    ) -> Result<Option<String>, ChatError> {
        let id = raw["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 128)
            .ok_or(ChatError::Packet)?;
        if raw["senderId"] != peer
            || raw["targetId"] != self.owner
            || ![Some("text"), Some("file")].contains(&raw["kind"].as_str())
        {
            return Err(ChatError::Packet);
        }
        let text = raw["text"]
            .as_str()
            .filter(|text| text.encode_utf16().count() <= 4000)
            .ok_or(ChatError::Packet)?;
        let mut file = if raw["kind"] == "file" {
            let file = &raw["file"];
            let name = file["name"]
                .as_str()
                .filter(|name| !name.is_empty() && name.encode_utf16().count() <= 255)
                .ok_or(ChatError::Packet)?;
            let size = file["size"]
                .as_u64()
                .filter(|size| *size > 0 && *size <= 9_007_199_254_740_991)
                .ok_or(ChatError::Packet)?;
            let hash = file["sha256"]
                .as_str()
                .filter(|hash| {
                    hash.len() == 64
                        && hash.bytes().all(|byte| {
                            byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
                        })
                })
                .ok_or(ChatError::Packet)?;
            if !text.is_empty() {
                return Err(ChatError::Packet);
            }
            Some(
                json!({"name":name,"size":size,"sha256":hash,"storedName":null,"savedPath":null,"sourceAvailable":false,"transferState":"missing","progress":0}),
            )
        } else {
            if text.trim().is_empty() || !raw["file"].is_null() {
                return Err(ChatError::Packet);
            }
            None
        };
        if let Some(file) = &mut file {
            if self.store.has_deletion(&self.owner, peer, id, true).map_err(|_| ChatError::Storage)?
                || self.store.has_deletion(&self.owner, peer, id, false).map_err(|_| ChatError::Storage)?
            {
                file["transferState"] = json!("deleted");
            }
        }
        if !self.message_epoch_allowed(raw) {
            return Err(ChatError::EpochMismatch);
        }
        let created_at = raw["createdAt"]
            .as_i64()
            .filter(|created| *created > 0 && *created <= now.saturating_add(300000))
            .ok_or(ChatError::Packet)?;
        let sequence = raw["sequence"]
            .as_i64()
            .filter(|sequence| *sequence > 0 && *sequence <= 9_007_199_254_740_991)
            .ok_or(ChatError::Packet)?;
        if self.store.has_deletion(&self.owner, peer, id, true).map_err(|_| ChatError::Storage)?
            || self.store.has_deletion(&self.owner, peer, id, false).map_err(|_| ChatError::Storage)?
        {
            return Ok(None);
        }
        if sequence <= self.store.cleared_through_seq(&self.owner, peer).map_err(|_| ChatError::Storage)? {
            return Ok(None);
        }
        if !messages.iter().any(|message| message.id == id) {
            let message = ChatMessage {
                id: id.into(),
                owner_id: self.owner.clone(),
                conversation_id: peer.into(),
                sender_id: peer.into(),
                target_id: self.owner.clone(),
                kind: raw["kind"].as_str().unwrap().into(),
                text: text.into(),
                created_at,
                sequence,
                delivery: "delivered".into(),
                file,
            };
            self.store
                .save(&message, now)
                .map_err(|_| ChatError::Storage)?;
            messages.push(message);
        }
        Ok(Some(id.into()))
    }

    fn apply_message_delete(
        &mut self,
        peer: &str,
        id: &str,
        messages: &mut Vec<ChatMessage>,
        now: i64,
    ) -> Result<(), ChatError> {
        self.finish_download(peer, id, "missing", now)?;
        if self.file_cancels.len() < 8 {
            self.file_cancels.push((peer.into(), id.into()));
        }
        self.store
            .store_deletion(&self.owner, peer, id, true)
            .map_err(|_| ChatError::Storage)?;
        if let Some(index) = messages.iter().position(|message| message.id == id) {
            let message = messages.remove(index);
            if let Some(name) = message
                .file
                .as_ref()
                .and_then(|file| file["storedName"].as_str())
            {
                self.file_broker()?
                    .delete(name)
                    .map_err(|_| ChatError::Storage)?;
            }
        }
        self.store
            .delete_from_conversation(&self.owner, peer, id)
            .map_err(|_| ChatError::Storage)?;
        Ok(())
    }

    fn apply_file_delete(
        &mut self,
        peer: &str,
        id: &str,
        messages: &mut Vec<ChatMessage>,
        now: i64,
    ) -> Result<(), ChatError> {
        self.store
            .store_file_deletion(&self.owner, peer, id, true, now)
            .map_err(|_| ChatError::Storage)?;
        if self.file_cancels.len() < 8 {
            self.file_cancels.push((peer.into(), id.into()));
        }
        self.finish_download(peer, id, "deleted", now)?;
        if let Some(message) = messages.iter_mut().find(|message| message.id == id) {
            if let Some(file) = message.file.as_mut() {
                if let Some(name) = file["storedName"].as_str() {
                    self.file_broker()?
                        .delete(name)
                        .map_err(|_| ChatError::Storage)?;
                }
                file["storedName"] = Value::Null;
                file["transferState"] = json!("deleted");
                file["sourceAvailable"] = json!(false);
                self.store
                    .save(message, now)
                    .map_err(|_| ChatError::Storage)?;
            }
        }
        Ok(())
    }

    fn control(
        &mut self,
        peer: &str,
        packet: Value,
        now: i64,
    ) -> Result<Vec<OutboundPacket>, ChatError> {
        let mut messages = self.messages(peer, now)?;
        let mut output = Vec::new();
        match packet["type"].as_str().ok_or(ChatError::Packet)? {
            "message" => {
                if let Some(id) =
                    self.accept_message(peer, &packet["message"], &mut messages, now)?
                {
                    if self.keys.contains_key(peer) {
                        output.push(self.secure(peer, json!({"type":"ack","messageId":id}))?);
                    }
                }
            }
            "sync-messages" => {
                let raw_messages = packet["messages"]
                    .as_array()
                    .filter(|items| !items.is_empty() && items.len() <= 128)
                    .ok_or(ChatError::Packet)?;
                let mut ids = Vec::new();
                for raw in raw_messages {
                    if let Some(id) = self.accept_message(peer, raw, &mut messages, now)? {
                        ids.push(id);
                    }
                }
                if self.keys.contains_key(peer) {
                    for chunk in ids.chunks(64) {
                        output.push(self.secure(peer, json!({"type":"ack","messageIds":chunk}))?);
                    }
                }
            }
            "ack" | "ack-through" | "read" | "read-through" => {
                let read = packet["type"].as_str().unwrap().starts_with("read");
                let sequence = packet["sequence"].as_i64();
                let ids: Vec<&str> = match packet.get("messageIds") {
                    Some(Value::Array(list)) => {
                        if list.is_empty() || list.len() > 128 {
                            return Err(ChatError::Packet);
                        }
                        let mut ids = Vec::with_capacity(list.len());
                        for value in list {
                            ids.push(
                                value
                                    .as_str()
                                    .filter(|id| !id.is_empty() && id.len() <= 128)
                                    .ok_or(ChatError::Packet)?,
                            );
                        }
                        ids
                    }
                    Some(_) => return Err(ChatError::Packet),
                    None => match packet["messageId"].as_str() {
                        Some(id) if !id.is_empty() && id.len() <= 128 => vec![id],
                        Some(_) => return Err(ChatError::Packet),
                        None => Vec::new(),
                    },
                };
                for message in messages.into_iter().filter(|message| {
                    message.sender_id == self.owner
                        && (ids.contains(&message.id.as_str())
                            || sequence.is_some_and(|sequence| message.sequence <= sequence))
                }) {
                    if message.delivery == "read" {
                        continue;
                    }
                    self.store
                        .set_delivery(
                            &self.owner,
                            peer,
                            &message.id,
                            if read { "read" } else { "delivered" },
                            now,
                        )
                        .map_err(|_| ChatError::Storage)?;
                }
            }
            "sync-request" => {
                let own_seqs: BTreeSet<i64> = messages
                    .iter()
                    .filter(|message| message.sender_id == self.owner)
                    .map(|message| message.sequence)
                    .collect();
                let mut sequence = 0;
                let mut acknowledged = 0;
                let mut read_through = 0;
                let mut missing = Vec::new();
                let mut peer_ids = Vec::new();
                for message in messages.iter().filter(|message| message.sender_id == peer) {
                    peer_ids.push(message.id.as_str());
                    if message.delivery == "read" {
                        read_through = read_through.max(message.sequence);
                    }
                    let mut gap_start = sequence + 1;
                    while gap_start < message.sequence && own_seqs.contains(&gap_start) {
                        gap_start += 1;
                    }
                    if message.sequence == gap_start {
                        acknowledged = message.sequence;
                    } else if gap_start < message.sequence {
                        let mut gap_end = message.sequence - 1;
                        while gap_end > gap_start && own_seqs.contains(&gap_end) {
                            gap_end -= 1;
                        }
                        if gap_start <= gap_end {
                            missing.push([gap_start, gap_end]);
                        }
                    }
                    sequence = sequence.max(message.sequence);
                }
                let (peer_count, peer_digest) = message_set_digest(&mut peer_ids);
                let missing = &missing[missing.len().saturating_sub(64)..];
                let mut state_payload = json!({
                    "type":"sync-state",
                    "sequence":sequence,
                    "missing":missing,
                    "peerCount":peer_count,
                    "peerDigest":peer_digest
                });
                if peer_ids.len() <= 128 {
                    state_payload["peerIds"] = json!(peer_ids);
                }
                output.push(self.secure(peer, state_payload)?);
                if acknowledged > 0 {
                    output.push(
                        self.secure(peer, json!({"type":"ack-through","sequence":acknowledged}))?,
                    );
                }
                if read_through > 0 {
                    self.mark_read_sent(peer, read_through);
                    output.push(
                        self.secure(peer, json!({"type":"read-through","sequence":read_through}))?,
                    );
                }
            }
            "sync-state" => {
                let sequence = packet["sequence"].as_i64().unwrap_or(0);
                let ranges = packet["missing"].as_array();
                let peer_mismatch = match (
                    packet["peerCount"].as_u64(),
                    packet["peerDigest"].as_str(),
                ) {
                    (Some(peer_count), Some(peer_digest)) => {
                        let mut own_ids: Vec<&str> = messages
                            .iter()
                            .filter(|message| {
                                message.sender_id == self.owner && message.sequence <= sequence
                            })
                            .map(|message| message.id.as_str())
                            .collect();
                        let (own_count, own_digest) = message_set_digest(&mut own_ids);
                        own_count != peer_count || own_digest != peer_digest
                    }
                    _ => false,
                };
                let seen_peer_ids: Option<BTreeSet<&str>> = packet["peerIds"]
                    .as_array()
                    .filter(|list| list.len() <= 128)
                    .filter(|list| {
                        packet["peerCount"]
                            .as_u64()
                            .is_some_and(|count| count == list.len() as u64)
                    })
                    .map(|list| {
                        list.iter()
                            .filter_map(|value| value.as_str())
                            .filter(|id| !id.is_empty() && id.len() <= 128)
                            .collect()
                    });
                let mut resend = Vec::new();
                for message in messages
                    .iter()
                    .filter(|message| message.sender_id == self.owner)
                {
                    let missing = ranges.is_some_and(|ranges| {
                        ranges.iter().take(64).any(|range| {
                            range[0]
                                .as_i64()
                                .is_some_and(|start| message.sequence >= start)
                                && range[1].as_i64().is_some_and(|end| message.sequence <= end)
                        })
                    });
                    let missing_by_ids = seen_peer_ids
                        .as_ref()
                        .is_some_and(|seen| message.sequence <= sequence && !seen.contains(message.id.as_str()));
                    let fallback_mismatch = seen_peer_ids.is_none()
                        && peer_mismatch
                        && message.sequence <= sequence
                        && message.delivery != "read";
                    if message.sequence > sequence || missing || missing_by_ids || fallback_mismatch {
                        resend.push(wire_message(message));
                    } else if !["delivered", "read"].contains(&message.delivery.as_str())
                        && (seen_peer_ids.is_some() || !peer_mismatch)
                    {
                        self.store
                            .set_delivery(&self.owner, peer, &message.id, "delivered", now)
                            .map_err(|_| ChatError::Storage)?;
                    }
                }
                output.extend(self.sync_message_batches(peer, resend)?);
                output.push(self.secure(peer, json!({"type":"sync-complete"}))?);
            }
            "message-delete" => {
                let id = packet["messageId"]
                    .as_str()
                    .filter(|id| !id.is_empty() && id.len() <= 128)
                    .ok_or(ChatError::Packet)?;
                self.apply_message_delete(peer, id, &mut messages, now)?;
            }
            "clear" => {
                let sequence = packet["clearedThroughSequence"]
                    .as_i64()
                    .filter(|sequence| *sequence >= 0 && *sequence <= 9_007_199_254_740_991)
                    .ok_or(ChatError::Packet)?;
                self.store
                    .set_cleared_through_seq(&self.owner, peer, sequence)
                    .map_err(|_| ChatError::Storage)?;
                let ids: Vec<String> = messages
                    .iter()
                    .filter(|message| message.sequence <= sequence)
                    .map(|message| message.id.clone())
                    .collect();
                for id in ids {
                    self.apply_message_delete(peer, &id, &mut messages, now)?;
                }
            }
            "sync-deletions" => {
                let message_ids = packet["messageIds"].as_array().ok_or(ChatError::Packet)?;
                let file_ids = packet["fileIds"].as_array().ok_or(ChatError::Packet)?;
                if message_ids.len() > 128 || file_ids.len() > 128 {
                    return Err(ChatError::Packet);
                }
                for value in message_ids {
                    let id = value
                        .as_str()
                        .filter(|id| !id.is_empty() && id.len() <= 128)
                        .ok_or(ChatError::Packet)?;
                    self.apply_message_delete(peer, id, &mut messages, now)?;
                }
                for value in file_ids {
                    let id = value
                        .as_str()
                        .filter(|id| !id.is_empty() && id.len() <= 128)
                        .ok_or(ChatError::Packet)?;
                    self.apply_file_delete(peer, id, &mut messages, now)?;
                }
            }
            "ping" => {
                output.push(self.secure(peer, json!({"type":"pong","sentAt":packet["sentAt"]}))?)
            }
            "pong" | "sync-complete" => {}
            "file-request" => {
                let id = packet["messageId"]
                    .as_str()
                    .filter(|id| !id.is_empty() && id.len() <= 128)
                    .ok_or(ChatError::Packet)?;
                #[cfg(feature = "native-media")]
                if packet.get("receiveCredit") != Some(&json!(1)) {
                    output.push(self.incompatible_file_protocol(peer, id)?);
                    return Ok(output);
                }
                if !messages.iter().any(|message| {
                    message.id == id && message.sender_id == self.owner && message.kind == "file"
                }) {
                    output.push(self.unavailable(peer, id)?);
                    return Ok(output);
                }
                if self.file_requests.len() < 8
                    && !self
                        .file_requests
                        .iter()
                        .any(|(friend, message)| friend == peer && message == id)
                {
                    self.file_requests.push((peer.into(), id.into()));
                }
            }
            "file-unavailable" | "file-delete" => {
                if packet["type"] == "file-unavailable" && packet["reason"] == "file-protocol-incompatible" {
                    let id = packet["messageId"].as_str().filter(|id| !id.is_empty() && id.len() <= 128).ok_or(ChatError::Packet)?;
                    if let Some(download) = self.downloads.get_mut(&(peer.into(), id.into())) {
                        download.metadata["failureReason"] = json!("file-protocol-incompatible");
                    }
                    self.finish_download(peer, id, "failed", now)?;
                    if self.file_cancels.len() < 8 { self.file_cancels.push((peer.into(), id.into())); }
                    return Ok(output);
                }
                if packet["type"] == "file-unavailable" && packet["reason"] == "transport-unavailable" {
                    let id = packet["messageId"].as_str().filter(|id| !id.is_empty() && id.len() <= 128).ok_or(ChatError::Packet)?;
                    self.finish_download(peer, id, "failed", now)?;
                    if self.file_cancels.len() < 8 { self.file_cancels.push((peer.into(), id.into())); }
                    return Ok(output);
                }
                let id = packet["messageId"]
                    .as_str()
                    .filter(|id| !id.is_empty() && id.len() <= 128)
                    .ok_or(ChatError::Packet)?;
                if packet["type"] == "file-delete" {
                    self.apply_file_delete(peer, id, &mut messages, now)?;
                    return Ok(output);
                }
                if !self.downloads.contains_key(&(peer.into(), id.into())) {
                    return Ok(output);
                }
                self.finish_download(peer, id, "deleted", now)?;
                if let Some(message) = messages
                    .iter_mut()
                    .find(|message| message.sender_id == peer && message.id == id)
                {
                    if let Some(file) = message.file.as_mut() {
                        if let Some(name) = file["storedName"].as_str() {
                            self.file_broker()?
                                .delete(name)
                                .map_err(|_| ChatError::Storage)?;
                        }
                        file["storedName"] = Value::Null;
                        file["transferState"] = json!("deleted");
                        file["sourceAvailable"] = json!(false);
                        self.store
                            .save(message, now)
                            .map_err(|_| ChatError::Storage)?;
                    }
                }
            }
            "file-cancel" => {
                let id = packet["messageId"]
                    .as_str()
                    .filter(|id| !id.is_empty() && id.len() <= 128)
                    .ok_or(ChatError::Packet)?;
                self.file_requests.retain(|(friend, message)| friend != peer || message != id);
                if self.file_cancels.len() < 8 {
                    self.file_cancels.push((peer.into(), id.into()));
                }
            }
            _ => return Err(ChatError::Packet),
        }
        Ok(output)
    }

    fn ensure_friend(&self, peer: &str) -> Result<(), ChatError> {
        if self.friends.contains(peer) {
            Ok(())
        } else {
            Err(ChatError::Packet)
        }
    }

    fn validate_packet(&self, peer: &str, packet: &Value) -> Result<(), ChatError> {
        if packet["version"] != 1 || packet["senderId"] != peer || packet["targetId"] != self.owner
        {
            return Err(ChatError::Packet);
        }
        Ok(())
    }

    fn key_packet(&self, peer: &str, reply: bool) -> Result<OutboundPacket, ChatError> {
        Ok(OutboundPacket { peer: peer.into(), direct: None, payload: json!({"version":1,"senderId":self.owner,"targetId":peer,"type":"key","reply":reply,"publicKey":self.identity.public_key().map_err(|_| ChatError::Identity)?}).to_string() })
    }

    fn secure(&self, peer: &str, mut packet: Value) -> Result<OutboundPacket, ChatError> {
        let key = self.keys.get(peer).ok_or(ChatError::Identity)?;
        packet["version"] = json!(1);
        packet["senderId"] = json!(self.owner);
        packet["targetId"] = json!(peer);
        let direct = packet.to_string();
        let payload =
            chat_crypto::encrypt(key, &packet.to_string()).map_err(|_| ChatError::Packet)?;
        let payload = json!({"version":1,"senderId":self.owner,"targetId":peer,"type":"encrypted","payload":payload}).to_string();
        if payload.len() > 64 * 1024 {
            return Err(ChatError::Packet);
        }
        Ok(OutboundPacket {
            peer: peer.into(),
            payload,
            direct: Some(direct),
        })
    }
}

impl Drop for ChatEngine {
    fn drop(&mut self) {
        self.lifetime.cancel();
    }
}

fn message_set_digest(ids: &mut [&str]) -> (u64, String) {
    use sha2::{Digest, Sha256};
    ids.sort_unstable();
    let mut hasher = Sha256::new();
    for id in ids.iter() {
        hasher.update(id.as_bytes());
        hasher.update([0]);
    }
    let hex = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    (ids.len() as u64, hex)
}

fn wire_message(message: &ChatMessage) -> Value {
    let file = message
        .file
        .as_ref()
        .map(|file| json!({"name":file["name"],"size":file["size"],"sha256":file["sha256"]}));
    json!({"id":message.id,"senderId":message.sender_id,"targetId":message.target_id,"kind":message.kind,"text":message.text,"createdAt":message.created_at,"sequence":message.sequence,"file":file})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_store::EPOCH_TEST_MS;
    use std::collections::VecDeque;

    #[cfg(feature = "native-media")]
    #[test]
    fn unsupported_file_requests_get_an_explicit_secure_refusal_without_a_sender_job() {
        use crate::file_jobs::incoming_tests::{Fixture, NOW};
        let mut fixture = Fixture::new();
        for capability in [None, Some(json!(0)), Some(json!(2)), Some(json!("1")), Some(Value::Null)] {
            let mut request = json!({"type":"file-request","messageId":fixture.id});
            if let Some(capability) = capability { request["receiveCredit"] = capability; }
            let request = fixture.bob.secure("alice", request).unwrap();
            let replies = fixture.alice.receive("bob", &request.payload, NOW + 1).unwrap();
            assert_eq!(replies.len(), 1);
            let reply: Value = serde_json::from_str(replies[0].direct.as_ref().unwrap()).unwrap();
            assert_eq!(reply["type"], "file-unavailable");
            assert_eq!(reply["reason"], "file-protocol-incompatible");
            assert_eq!(reply["receiveCredit"], 1);
            assert!(fixture.alice.take_file_requests().is_empty());
            assert!(fixture.alice.outgoing_file("bob", &fixture.id, NOW + 1).is_ok());
        }
    }

    #[cfg(feature = "native-media")]
    #[test]
    fn explicit_file_protocol_refusal_retires_only_the_original_download_without_deleting_the_offer() {
        use crate::file_jobs::incoming_tests::{Fixture, NOW};
        let mut fixture = Fixture::new();
        let offered = fixture.bob.messages("alice", NOW).unwrap().remove(0).file.unwrap();
        let original = fixture.request();
        let refusal = fixture.alice.incompatible_file_protocol("bob", &fixture.id).unwrap();
        fixture.bob.receive("alice", &refusal.payload, NOW + 2).unwrap();
        assert!(!original.alive());
        assert!(!fixture.bob.is_downloading("alice", &fixture.id));
        let message = fixture.bob.messages("alice", NOW + 2).unwrap().remove(0);
        let file = message.file.unwrap();
        assert_eq!(file["transferState"], "failed");
        assert_eq!(file["failureReason"], "file-protocol-incompatible");
        for field in ["name", "size", "sha256", "sourceAvailable"] { assert_eq!(file[field], offered[field]); }
        assert!(fixture.alice.outgoing_file("bob", &fixture.id, NOW + 2).is_ok());
        let (_, replacement) = fixture.bob.request_file_tracked("alice", &fixture.id, NOW + 3).unwrap();
        assert!(!original.same(&replacement));
        assert!(fixture.bob.messages("alice", NOW + 3).unwrap()[0].file.as_ref().unwrap().get("failureReason").is_none());
    }

    #[cfg(feature = "native-media")]
    #[test]
    fn cancelling_an_unpumped_file_request_cannot_recreate_a_pending_sender() {
        use crate::file_jobs::incoming_tests::{Fixture, NOW};
        let mut fixture = Fixture::new();
        let request = fixture.bob.secure("alice", json!({"type":"file-request","messageId":fixture.id,"receiveCredit":1})).unwrap();
        fixture.alice.receive("bob", &request.payload, NOW + 1).unwrap();
        let cancel = fixture.bob.secure("alice", json!({"type":"file-cancel","messageId":fixture.id})).unwrap();
        fixture.alice.receive("bob", &cancel.payload, NOW + 2).unwrap();
        assert!(fixture.alice.take_file_requests().is_empty());
        assert_eq!(fixture.alice.take_file_cancels(), vec![("bob".into(), fixture.id.clone())]);
    }

    #[cfg(feature = "native-media")]
    #[test]
    fn deletion_and_file_controls_reject_missing_empty_and_oversized_message_ids() {
        use crate::file_jobs::incoming_tests::{Fixture, NOW};
        for packet in [
            json!({"type":"message-delete"}),
            json!({"type":"message-delete","messageId":""}),
            json!({"type":"message-delete","messageId":"a".repeat(129)}),
            json!({"type":"file-cancel"}),
            json!({"type":"file-cancel","messageId":""}),
            json!({"type":"file-cancel","messageId":"a".repeat(129)}),
            json!({"type":"file-unavailable"}),
            json!({"type":"file-unavailable","messageId":""}),
            json!({"type":"file-unavailable","messageId":"a".repeat(129)}),
        ] {
            let mut fixture = Fixture::new();
            let packet = fixture.bob.secure("alice", packet).unwrap();
            assert!(fixture.alice.receive("bob", &packet.payload, NOW + 1).is_err());
            assert!(fixture.alice.take_file_cancels().is_empty());
        }
    }

    #[cfg(feature = "native-media")]
    #[test]
    fn rejecting_legacy_incoming_cancels_the_remote_sender_without_deleting_its_source() {
        use crate::file_jobs::incoming_tests::{Fixture, NOW};
        let mut fixture = Fixture::new();
        let original = fixture.request();
        let packets = fixture.bob.reject_file_protocol("alice", NOW + 2);
        assert_eq!(packets.len(), 1);
        let packet: Value = serde_json::from_str(packets[0].direct.as_ref().unwrap()).unwrap();
        assert_eq!(packet["type"], "file-cancel");
        assert_eq!(packet["reason"], "file-protocol-incompatible");
        fixture.alice.receive("bob", &packets[0].payload, NOW + 2).unwrap();
        assert!(!original.alive());
        assert!(fixture.alice.outgoing_file("bob", &fixture.id, NOW + 2).is_ok());
        let file = fixture.bob.messages("alice", NOW + 2).unwrap().remove(0).file.unwrap();
        assert_eq!(file["transferState"], "failed");
        assert_eq!(file["failureReason"], "file-protocol-incompatible");
    }

    #[cfg(all(windows, feature = "native-media"))]
    #[tokio::test]
    async fn native_begun_receipt_requires_exact_original_download_and_preserves_recreated_foreign_expired_and_peer_retired_siblings(
    ) {
        use crate::file_jobs::incoming_tests::{Fixture, BYTES, NOW};
        for mode in [
            "current",
            "foreign",
            "recreated",
            "expired",
            "peer-retired",
            "cancel-before-open",
        ] {
            let mut fixture = Fixture::new();
            let original = fixture.request();
            let frame = crate::files::encode_frame(
                &ChunkHeader {
                    version: 1,
                    sender_id: "alice".into(),
                    target_id: "bob".into(),
                    message_id: fixture.id.clone(),
                    transfer_id: "owned-begin".into(),
                    kind: "file-begin".into(),
                    offset: None,
                },
                &[],
            )
            .unwrap();
            let pending = fixture.bob.prepare_file_begin("alice", &frame).unwrap();
            assert!(pending.original().same(&original));
            assert!(fixture.bob.prepare_file_begin("alice", &frame).is_err());
            assert!(fixture
                .receive("file-chunk", "owned-begin", Some(0), BYTES)
                .is_err());
            assert!(fixture
                .receive("file-complete", "owned-begin", None, &[])
                .is_err());
            assert_eq!(
                std::fs::read_dir(fixture.root.path().join("bob-cache"))
                    .unwrap()
                    .count(),
                0
            );
            if mode == "cancel-before-open" {
                original.cancel();
            }
            let begun = pending.finish(|| true);
            let mut foreign = None;
            let current = match mode {
                "foreign" => {
                    let mut engine = ChatEngine::new(
                        "bob".into(),
                        ChatIdentity::import(&fixture.bob.identity.export().unwrap()).unwrap(),
                        ChatStore::open(&fixture.root.path().join("bob.sqlite")).unwrap(),
                    );
                    engine.set_friends(["alice".into()]);
                    engine
                        .set_file_root(&fixture.root.path().join("foreign-cache"))
                        .unwrap();
                    let packet = fixture.alice.open("bob").unwrap();
                    for reply in engine.receive("alice", &packet.payload, NOW + 3).unwrap() {
                        fixture
                            .alice
                            .receive("bob", &reply.payload, NOW + 3)
                            .unwrap();
                    }
                    let (_, candidate) = engine
                        .request_file_tracked("alice", &fixture.id, NOW + 3)
                        .unwrap();
                    engine.receive_file("alice", &frame, NOW + 3).unwrap();
                    foreign = Some((engine, candidate));
                    None
                }
                "recreated" => {
                    fixture.bob.cancel_file_tracked(&original, NOW + 3).unwrap();
                    fixture.jobs.cancel_granted(&original);
                    let replacement = fixture.request();
                    fixture
                        .receive("file-begin", "owned-begin", None, &[])
                        .unwrap();
                    Some(replacement)
                }
                "expired" => {
                    fixture.bob.expire_downloads(NOW + 30_002);
                    None
                }
                "peer-retired" => {
                    fixture.bob.set_friends(Vec::new());
                    None
                }
                "current" => Some(original.clone()),
                _ => None,
            };
            let target = foreign
                .as_mut()
                .map(|(engine, _)| engine)
                .unwrap_or(&mut fixture.bob);
            let received = target.receive_begun_file(begun, NOW + 4, || true);
            assert_eq!(received.is_ok(), mode == "current");
            if let Some(current) = current {
                assert!(current.active_in(&fixture.bob));
                let progress = fixture.bob.file_progress("alice", &fixture.id).unwrap();
                assert_eq!(progress.progress(), 0.0);
                assert!(crate::application::account::ChatView::from_engine(
                    &fixture.bob,
                    "alice",
                    NOW + 4
                )
                .unwrap()
                .accepts_progress(&progress));
                let mut header = crate::files::decode_frame(&frame).unwrap().0;
                header.kind = "file-chunk".into();
                header.offset = Some(1);
                assert!(fixture
                    .bob
                    .prepare_file_append(
                        "alice",
                        crate::files::encode_frame(&header, BYTES).unwrap()
                    )
                    .is_err());
                fixture
                    .receive("file-chunk", "owned-begin", Some(0), BYTES)
                    .unwrap();
                let (_, receipt) = fixture
                    .receive("file-complete", "owned-begin", None, &[])
                    .unwrap();
                assert!(receipt.unwrap().original.same(&current));
            } else if let Some((engine, candidate)) = foreign.as_mut() {
                assert!(candidate.active_in(engine));
                engine.cancel_file_tracked(candidate, NOW + 5).unwrap();
                fixture.bob.cancel_file_tracked(&original, NOW + 5).unwrap();
            } else if mode == "cancel-before-open" {
                fixture.bob.cancel_file_tracked(&original, NOW + 5).unwrap();
            }
            assert_eq!(
                std::fs::read_dir(fixture.root.path().join("bob-cache"))
                    .unwrap()
                    .count(),
                usize::from(mode == "current" || mode == "recreated")
            );
            fixture.jobs.finish().await.unwrap();
            assert_eq!(
                std::fs::read(fixture.root.path().join("owned-source.bin")).unwrap(),
                BYTES
            );
            assert!(!fixture.target.exists());
        }
    }

    #[cfg(all(windows, feature = "native-media"))]
    #[tokio::test]
    async fn flushed_cache_metadata_cancellation_never_publishes_a_retired_download_before_or_after_sqlite_write(
    ) {
        use crate::file_jobs::incoming_tests::{Fixture, BYTES, NOW};
        let mut results = Vec::new();
        for after_write in [false, true] {
            let mut fixture = Fixture::new();
            let original = fixture.request();
            fixture
                .receive("file-begin", "owned-flush", None, &[])
                .unwrap();
            fixture
                .receive("file-chunk", "owned-flush", Some(0), BYTES)
                .unwrap();
            let frame = crate::files::encode_frame(
                &ChunkHeader {
                    version: 1,
                    sender_id: "alice".into(),
                    target_id: "bob".into(),
                    message_id: fixture.id.clone(),
                    transfer_id: "owned-flush".into(),
                    kind: "file-complete".into(),
                    offset: None,
                },
                &[],
            )
            .unwrap();
            let flushed = fixture
                .bob
                .prepare_file_flush("alice", &frame)
                .unwrap()
                .finish(|| true);
            let (entered, started) = std::sync::mpsc::channel();
            let (release, held) = std::sync::mpsc::channel();
            let hold: Box<dyn FnOnce() + Send> = Box::new(move || {
                let _ = entered.send(());
                let _ = held.recv_timeout(std::time::Duration::from_secs(5));
            });
            if after_write {
                fixture.bob.flushed_metadata_written_hold = Some(hold);
            } else {
                fixture.bob.flushed_metadata_hold = Some(hold);
            }
            let mut engine = fixture.bob;
            let thread = std::thread::spawn(move || {
                let result = engine.receive_flushed_file(flushed, NOW + 3, || true);
                (engine, result)
            });
            let entered = started.recv_timeout(std::time::Duration::from_secs(2));
            original.cancel();
            let _ = release.send(());
            let (engine, result) = thread.join().unwrap();
            fixture.bob = engine;
            let messages = fixture.bob.messages("alice", NOW + 4).unwrap();
            let file = messages[0].file.as_ref().unwrap();
            let unpublished = file["storedName"].is_null()
                && file["savedPath"].is_null()
                && file["transferState"] != "available";
            let cached = std::fs::read_dir(fixture.root.path().join("bob-cache"))
                .unwrap()
                .count();
            fixture.jobs.finish().await.unwrap();
            results.push((
                after_write,
                entered.is_ok(),
                result.is_err(),
                unpublished,
                cached,
            ));
        }
        assert!(results.iter().all(|result| result.1));
        assert!(
            results
                .iter()
                .all(|result| result.2 && result.3 && result.4 == 0),
            "retired native cache metadata was published: {results:?}"
        );
    }

    #[cfg(all(windows, feature = "native-media"))]
    #[tokio::test]
    async fn native_flushed_completion_rejects_foreign_recreated_expired_and_peer_retired_authority_without_harming_current_transfer(
    ) {
        use crate::file_jobs::incoming_tests::{Fixture, BYTES, NOW};
        for mode in ["foreign", "recreated", "expired", "peer-retired"] {
            let mut fixture = Fixture::new();
            let original = fixture.request();
            fixture
                .receive("file-begin", "owned-flush", None, &[])
                .unwrap();
            fixture
                .receive("file-chunk", "owned-flush", Some(0), BYTES)
                .unwrap();
            let frame = crate::files::encode_frame(
                &ChunkHeader {
                    version: 1,
                    sender_id: "alice".into(),
                    target_id: "bob".into(),
                    message_id: fixture.id.clone(),
                    transfer_id: "owned-flush".into(),
                    kind: "file-complete".into(),
                    offset: None,
                },
                &[],
            )
            .unwrap();
            let pending = fixture.bob.prepare_file_flush("alice", &frame).unwrap();
            assert!(pending.original().same(&original));
            assert!(fixture.bob.prepare_file_flush("alice", &frame).is_err());
            assert!(original.active_in(&fixture.bob));
            let flushed = pending.finish(|| true);
            let mut foreign = None;
            let replacement = match mode {
                "foreign" => {
                    let mut engine = ChatEngine::new(
                        "bob".into(),
                        ChatIdentity::import(&fixture.bob.identity.export().unwrap()).unwrap(),
                        ChatStore::open(&fixture.root.path().join("bob.sqlite")).unwrap(),
                    );
                    engine.set_friends(["alice".into()]);
                    engine
                        .set_file_root(&fixture.root.path().join("foreign-cache"))
                        .unwrap();
                    let packet = fixture.alice.open("bob").unwrap();
                    for reply in engine.receive("alice", &packet.payload, NOW + 3).unwrap() {
                        fixture
                            .alice
                            .receive("bob", &reply.payload, NOW + 3)
                            .unwrap();
                    }
                    engine.request_file("alice", &fixture.id, NOW + 3).unwrap();
                    foreign = Some(engine);
                    None
                }
                "recreated" => {
                    fixture.bob.cancel_file_tracked(&original, NOW + 3).unwrap();
                    fixture.jobs.cancel_granted(&original);
                    let replacement = fixture.request();
                    fixture
                        .receive("file-begin", "owned-flush", None, &[])
                        .unwrap();
                    fixture
                        .receive("file-chunk", "owned-flush", Some(0), BYTES)
                        .unwrap();
                    Some(replacement)
                }
                "expired" => {
                    fixture.bob.expire_downloads(NOW + 30_002);
                    None
                }
                _ => {
                    fixture.bob.set_friends(Vec::new());
                    None
                }
            };
            let target = foreign.as_mut().unwrap_or(&mut fixture.bob);
            assert!(target
                .receive_flushed_file(flushed, NOW + 4, || true)
                .is_err());
            assert_eq!(
                std::fs::read_dir(fixture.root.path().join("bob-cache"))
                    .unwrap()
                    .count(),
                usize::from(mode == "recreated")
            );
            if let Some(replacement) = replacement {
                assert!(replacement.active_in(&fixture.bob) && !replacement.same(&original));
                let (_, receipt) = fixture
                    .receive("file-complete", "owned-flush", None, &[])
                    .unwrap();
                assert!(receipt.unwrap().original.same(&replacement));
                assert_eq!(
                    fixture
                        .bob
                        .cached_file("alice", &fixture.id, NOW + 4)
                        .unwrap()
                        .1
                        .size,
                    BYTES.len() as u64
                );
            }
            if mode == "foreign" {
                assert!(original.active_in(&fixture.bob));
                fixture.bob.cancel_file_tracked(&original, NOW + 5).unwrap();
            } else if mode != "recreated" {
                assert!(!original.alive());
            }
            fixture.jobs.finish().await.unwrap();
            assert_eq!(
                std::fs::read(fixture.root.path().join("owned-source.bin")).unwrap(),
                BYTES
            );
            assert!(!fixture.target.exists());
        }
    }

    #[cfg(all(windows, feature = "native-media"))]
    #[tokio::test]
    async fn native_appended_result_cannot_restore_recreated_download_and_preserves_original_offsets_until_joined_application(
    ) {
        use crate::file_jobs::incoming_tests::{Fixture, BYTES, NOW};
        for replacing in [false, true] {
            let mut fixture = Fixture::new();
            let original = fixture.request();
            fixture
                .receive("file-begin", "owned-append", None, &[])
                .unwrap();
            let frame = crate::files::encode_frame(
                &ChunkHeader {
                    version: 1,
                    sender_id: "alice".into(),
                    target_id: "bob".into(),
                    message_id: fixture.id.clone(),
                    transfer_id: "owned-append".into(),
                    kind: "file-chunk".into(),
                    offset: Some(0),
                },
                BYTES,
            )
            .unwrap();
            let pending = fixture
                .bob
                .prepare_file_append("alice", frame.clone())
                .unwrap();
            assert!(pending.original().same(&original));
            assert!(fixture.bob.prepare_file_append("alice", frame).is_err());
            assert_eq!(
                fixture
                    .bob
                    .file_progress("alice", &fixture.id)
                    .unwrap()
                    .progress(),
                0.0
            );
            let appended = pending.finish(|| true);
            assert_eq!(
                fixture
                    .bob
                    .file_progress("alice", &fixture.id)
                    .unwrap()
                    .progress(),
                0.0
            );
            let current = if replacing {
                fixture.bob.cancel_file_tracked(&original, NOW + 3).unwrap();
                fixture.jobs.cancel_granted(&original);
                let replacement = fixture.request();
                fixture
                    .receive("file-begin", "owned-append", None, &[])
                    .unwrap();
                fixture
                    .receive("file-chunk", "owned-append", Some(0), BYTES)
                    .unwrap();
                assert!(fixture
                    .bob
                    .receive_appended_file(appended, NOW + 4, || true)
                    .is_err());
                assert!(replacement.active_in(&fixture.bob));
                replacement
            } else {
                assert_eq!(
                    fixture
                        .bob
                        .receive_appended_file(appended, NOW + 3, || true)
                        .unwrap()
                        .0,
                    (fixture.id.clone(), 1.0, false)
                );
                original
            };
            assert!(fixture.bob.is_downloading("alice", &fixture.id));
            assert_eq!(
                fixture
                    .bob
                    .file_progress("alice", &fixture.id)
                    .unwrap()
                    .progress(),
                1.0
            );
            assert!(crate::application::account::ChatView::from_engine(
                &fixture.bob,
                "alice",
                NOW + 4
            )
            .is_ok());
            let (_, receipt) = fixture
                .receive("file-complete", "owned-append", None, &[])
                .unwrap();
            assert!(receipt.unwrap().original.same(&current));
            assert_eq!(
                fixture
                    .bob
                    .cached_file("alice", &fixture.id, NOW + 5)
                    .unwrap()
                    .1
                    .size,
                BYTES.len() as u64
            );
            fixture.jobs.finish().await.unwrap();
            assert_eq!(
                std::fs::read(fixture.root.path().join("owned-source.bin")).unwrap(),
                BYTES
            );
            assert!(!fixture.target.exists());
        }
    }

    #[cfg(all(windows, feature = "native-media"))]
    #[tokio::test]
    async fn progress_observation_never_extends_original_download_job_or_admission_lifetime() {
        let mut fixture = crate::file_jobs::incoming_tests::Fixture::new();
        let original = fixture.request();
        let owners = Arc::strong_count(&original.0);
        let receipt = fixture.bob.file_progress("alice", &fixture.id).unwrap();
        assert_eq!(Arc::strong_count(&original.0), owners);
        let view =
            crate::application::account::ChatView::from_engine(&fixture.bob, "alice", 90_000_002)
                .unwrap();
        assert_eq!(Arc::strong_count(&original.0), owners);
        assert!(view.accepts_progress(&receipt));
        fixture.jobs.finish().await.unwrap();
    }

    #[test]
    fn encrypted_delivery_ack_read_and_key_pinning_survive_storage() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("alice.sqlite")).unwrap(),
        );
        let mut bob = ChatEngine::new(
            "bob".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("bob.sqlite")).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        let now = EPOCH_TEST_MS * 3;
        let mut queue: VecDeque<_> = alice
            .send_text("bob", "local encrypted fixture", now)
            .unwrap()
            .into_iter()
            .map(|packet| ("alice", packet))
            .collect();
        let mut delivered = 0;
        while let Some((sender, packet)) = queue.pop_front() {
            assert!(!packet.payload.contains("local encrypted fixture"));
            let (next_sender, replies) = if sender == "alice" {
                ("bob", bob.receive(sender, &packet.payload, now).unwrap())
            } else {
                (
                    "alice",
                    alice.receive(sender, &packet.payload, now).unwrap(),
                )
            };
            queue.extend(replies.into_iter().map(|packet| (next_sender, packet)));
            delivered += 1;
            assert!(delivered < 32);
        }
        assert_eq!(
            bob.messages("alice", now).unwrap()[0].text,
            "local encrypted fixture"
        );
        assert_eq!(alice.messages("bob", now).unwrap()[0].delivery, "delivered");
        for packet in bob.mark_read("alice", now).unwrap() {
            alice.receive("bob", &packet.payload, now).unwrap();
        }
        assert!(bob.mark_read("alice", now).unwrap().is_empty());
        assert_eq!(alice.messages("bob", now).unwrap()[0].delivery, "read");
        let mut replacement = ChatEngine::new(
            "bob".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("other.sqlite")).unwrap(),
        );
        replacement.set_friends(["alice".into()]);
        assert!(matches!(
            alice.receive("bob", &replacement.open("alice").unwrap().payload, now),
            Err(ChatError::Identity)
        ));
    }

    #[test]
    fn clear_conversation_deletes_both_sides_and_keeps_sync_from_resurrecting_history() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("alice.sqlite")).unwrap(),
        );
        let mut bob = ChatEngine::new(
            "bob".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("bob.sqlite")).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        let now = EPOCH_TEST_MS * 3;
        let mut queue = VecDeque::new();
        queue.extend(
            alice
                .send_text("bob", "alice fixture", now)
                .unwrap()
                .into_iter()
                .map(|packet| ("alice", packet)),
        );
        queue.extend(
            bob.send_text("alice", "bob fixture", now)
                .unwrap()
                .into_iter()
                .map(|packet| ("bob", packet)),
        );
        let mut rounds = 0;
        while let Some((sender, packet)) = queue.pop_front() {
            let (next_sender, replies) = if sender == "alice" {
                ("bob", bob.receive(sender, &packet.payload, now).unwrap())
            } else {
                ("alice", alice.receive(sender, &packet.payload, now).unwrap())
            };
            queue.extend(replies.into_iter().map(|reply| (next_sender, reply)));
            rounds += 1;
            assert!(rounds < 64);
        }
        assert_eq!(alice.messages("bob", now).unwrap().len(), 2);
        assert_eq!(bob.messages("alice", now).unwrap().len(), 2);
        let mut cleared = alice.clear_conversation("bob", now).unwrap();
        assert_eq!(cleared.len(), 1);
        let mut pending: VecDeque<_> = cleared.drain(..).collect();
        while let Some(packet) = pending.pop_front() {
            let replies = bob.receive("alice", &packet.payload, now).unwrap();
            pending.extend(replies);
            rounds += 1;
            assert!(rounds < 96);
        }
        assert!(alice.messages("bob", now).unwrap().is_empty());
        assert!(bob.messages("alice", now).unwrap().is_empty());
        assert!(alice.unacknowledged_peers(now).unwrap().is_empty());
        let sync = bob.sync_request("alice").unwrap().unwrap();
        let replies = alice.receive("bob", &sync.payload, now).unwrap();
        assert!(!replies.is_empty());
        for packet in replies {
            for reply in bob.receive("alice", &packet.payload, now).unwrap() {
                assert!(alice.receive("bob", &reply.payload, now).unwrap().is_empty());
            }
        }
        assert!(bob.messages("alice", now).unwrap().is_empty());
        assert!(alice.messages("bob", now).unwrap().is_empty());
        assert!(alice.clear_conversation("stranger", now).is_err());
        assert!(alice.sync_request("stranger").is_err());
    }

    #[test]
    fn deleted_message_tombstone_blocks_resurrection_from_peer_resend() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("alice.sqlite")).unwrap(),
        );
        let mut bob = ChatEngine::new(
            "bob".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("bob.sqlite")).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        let now = EPOCH_TEST_MS * 3;
        let open = alice.open("bob").unwrap();
        for reply in bob.receive("alice", &open.payload, now).unwrap() {
            for back in alice.receive("bob", &reply.payload, now).unwrap() {
                let _ = bob.receive("alice", &back.payload, now).unwrap();
            }
        }
        let packet = bob
            .send_text("alice", "old fixture", now)
            .unwrap()
            .into_iter()
            .find(|packet| packet.peer == "alice")
            .unwrap();
        for reply in alice.receive("bob", &packet.payload, now).unwrap() {
            let _ = bob.receive("alice", &reply.payload, now).unwrap();
        }
        assert_eq!(alice.messages("bob", now).unwrap().len(), 1);
        alice.clear_conversation("bob", now).unwrap();
        assert!(alice.messages("bob", now).unwrap().is_empty());
        assert!(alice.receive("bob", &packet.payload, now).unwrap().is_empty());
        assert!(alice.messages("bob", now).unwrap().is_empty());
    }

    #[test]
    fn unacknowledged_peers_tracks_pending_delivery_and_sync_requires_a_peer_key() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("alice.sqlite")).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        let now = EPOCH_TEST_MS * 3;
        assert!(alice.sync_request("bob").unwrap().is_none());
        assert!(alice.unacknowledged_peers(now).unwrap().is_empty());
        alice.send_text("bob", "pending fixture", now).unwrap();
        assert_eq!(alice.unacknowledged_peers(now).unwrap(), vec!["bob"]);
        assert_eq!(
            alice.messages("bob", now).unwrap()[0].delivery,
            "pending"
        );
    }

    #[test]
    fn key_request_is_answered_even_when_peer_key_is_already_derived() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("alice.sqlite")).unwrap(),
        );
        let mut bob = ChatEngine::new(
            "bob".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("bob.sqlite")).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        let now = EPOCH_TEST_MS * 3;
        assert!(!bob.receive("alice", &alice.open("bob").unwrap().payload, now).unwrap().is_empty());
        let replies = bob.receive("alice", &alice.open("bob").unwrap().payload, now).unwrap();
        let reply: Value = serde_json::from_str(&replies[0].payload).unwrap();
        assert_eq!(reply["type"], "key");
        assert_eq!(reply["reply"], true);
    }

    #[test]
    fn pending_deletions_replays_file_and_message_tombstones() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("alice.sqlite")).unwrap(),
        );
        let mut bob = ChatEngine::new(
            "bob".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("bob.sqlite")).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        alice.set_file_root(&root.path().join("alice-cache")).unwrap();
        bob.set_file_root(&root.path().join("bob-cache")).unwrap();
        let now = EPOCH_TEST_MS * 3;
        let open = alice.open("bob").unwrap();
        for reply in bob.receive("alice", &open.payload, now).unwrap() {
            let _ = alice.receive("bob", &reply.payload, now).unwrap();
        }
        let source = root.path().join("source.bin");
        std::fs::write(&source, b"payload").unwrap();
        let staged = alice.file_broker().unwrap().stage_cancellable(&source, &CancellationToken::new()).unwrap();
        let packets = alice.send_file("bob", staged.info().clone(), now).unwrap();
        staged.commit();
        for packet in packets {
            let _ = bob.receive("alice", &packet.payload, now).unwrap();
        }
        let id = bob.messages("alice", now).unwrap()[0].id.clone();
        let cleared = alice.clear_file("bob", &id, now).unwrap();
        for packet in cleared {
            let _ = bob.receive("alice", &packet.payload, now).unwrap();
        }
        let cleared_file = bob.messages("alice", now).unwrap().remove(0).file.unwrap();
        assert_eq!(cleared_file["transferState"], "deleted");
        assert_eq!(alice.pending_deletion_peers(now).unwrap(), vec!["bob"]);
        let replay = alice.pending_deletions("bob", now).unwrap();
        let inner: Value = serde_json::from_str(replay[0].direct.as_deref().unwrap()).unwrap();
        assert_eq!(inner["type"], "sync-deletions");
        assert_eq!(inner["fileIds"], json!([id]));
        assert_eq!(inner["messageIds"], json!([]));
        alice.remove("bob", &id, now).unwrap();
        let replay = alice.pending_deletions("bob", now).unwrap();
        assert!(replay.iter().any(|packet| {
            serde_json::from_str::<Value>(packet.direct.as_deref().unwrap())
                .is_ok_and(|inner| {
                    inner["type"] == "sync-deletions"
                        && inner["messageIds"].as_array().is_some_and(|ids| ids.iter().any(|item| item == id.as_str()))
                })
        }));
    }

    #[test]
    fn bidirectional_open_sync_restores_missing_history_and_is_quiet_when_in_sync() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("alice.sqlite")).unwrap(),
        );
        let mut bob = ChatEngine::new(
            "bob".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("bob.sqlite")).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        let now = EPOCH_TEST_MS * 3;
        let mut queue: VecDeque<(bool, OutboundPacket)> = VecDeque::new();
        queue.extend(alice.send_text("bob", "from alice", now).unwrap().into_iter().map(|packet| (true, packet)));
        queue.extend(bob.send_text("alice", "from bob", now).unwrap().into_iter().map(|packet| (false, packet)));
        let mut rounds = 0;
        while let Some((from_alice, packet)) = queue.pop_front() {
            let replies = if from_alice { bob.receive("alice", &packet.payload, now).unwrap() } else { alice.receive("bob", &packet.payload, now).unwrap() };
            queue.extend(replies.into_iter().map(|reply| (!from_alice, reply)));
            rounds += 1;
            assert!(rounds < 160);
        }
        assert_eq!(alice.messages("bob", now).unwrap().len(), 2);
        assert_eq!(bob.messages("alice", now).unwrap().len(), 2);
        assert!(alice.unacknowledged_peers(now).unwrap().is_empty());
        assert!(bob.unacknowledged_peers(now).unwrap().is_empty());
        let alice_message = alice.messages("bob", now).unwrap().into_iter().find(|message| message.sender_id == "alice").unwrap();
        bob.store.delete("bob", &alice_message.id).unwrap();
        let mut quiet_queue: VecDeque<(bool, OutboundPacket)> = VecDeque::new();
        quiet_queue.push_back((false, bob.open("alice").unwrap()));
        quiet_queue.push_back((false, bob.sync_request("alice").unwrap().unwrap()));
        let mut observed = Vec::new();
        rounds = 0;
        while let Some((from_alice, packet)) = quiet_queue.pop_front() {
            if let Some(inner) = packet.direct.as_deref().and_then(|value| serde_json::from_str::<Value>(value).ok()) {
                observed.push(inner["type"].as_str().unwrap_or_default().to_owned());
            }
            let replies = if from_alice { bob.receive("alice", &packet.payload, now).unwrap() } else { alice.receive("bob", &packet.payload, now).unwrap() };
            quiet_queue.extend(replies.into_iter().map(|reply| (!from_alice, reply)));
            rounds += 1;
            assert!(rounds < 160);
        }
        assert!(observed.iter().any(|kind| kind == "sync-messages"));
        assert_eq!(bob.messages("alice", now).unwrap().len(), 2);
        assert!(alice.unacknowledged_peers(now).unwrap().is_empty());
        let mut steady_queue: VecDeque<(bool, OutboundPacket)> = VecDeque::new();
        steady_queue.push_back((false, bob.open("alice").unwrap()));
        steady_queue.push_back((false, bob.sync_request("alice").unwrap().unwrap()));
        let mut steady = Vec::new();
        rounds = 0;
        while let Some((from_alice, packet)) = steady_queue.pop_front() {
            if let Some(inner) = packet.direct.as_deref().and_then(|value| serde_json::from_str::<Value>(value).ok()) {
                steady.push(inner["type"].as_str().unwrap_or_default().to_owned());
            }
            let replies = if from_alice { bob.receive("alice", &packet.payload, now).unwrap() } else { alice.receive("bob", &packet.payload, now).unwrap() };
            steady_queue.extend(replies.into_iter().map(|reply| (!from_alice, reply)));
            rounds += 1;
            assert!(rounds < 160);
        }
        assert!(!steady.iter().any(|kind| kind == "message" || kind == "sync-messages"));
    }

    #[test]
    fn offline_outbox_survives_restart_and_delivers_when_peer_returns() {
        let root = tempfile::tempdir().unwrap();
        let alice_path = root.path().join("alice.sqlite");
        let bob_path = root.path().join("bob.sqlite");
        let alice_identity = ChatIdentity::generate();
        let bob_identity = ChatIdentity::generate();
        let alice_export = alice_identity.export().unwrap();
        let bob_export = bob_identity.export().unwrap();
        let now = EPOCH_TEST_MS * 3;
        let mut alice = ChatEngine::new("alice".into(), alice_identity, ChatStore::open(&alice_path).unwrap());
        let mut bob = ChatEngine::new("bob".into(), bob_identity, ChatStore::open(&bob_path).unwrap());
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        let mut handshake: VecDeque<(bool, OutboundPacket)> = VecDeque::new();
        handshake.push_back((true, alice.open("bob").unwrap()));
        let mut rounds = 0;
        while let Some((from_alice, packet)) = handshake.pop_front() {
            let replies = if from_alice { bob.receive("alice", &packet.payload, now).unwrap() } else { alice.receive("bob", &packet.payload, now).unwrap() };
            handshake.extend(replies.into_iter().map(|reply| (!from_alice, reply)));
            rounds += 1;
            assert!(rounds < 80);
        }
        let queued = alice.send_text("bob", "sent while offline", now).unwrap();
        assert!(!queued.is_empty());
        assert_eq!(alice.messages("bob", now).unwrap()[0].delivery, "sent");
        drop(alice);
        drop(bob);
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::import(&alice_export).unwrap(),
            ChatStore::open(&alice_path).unwrap(),
        );
        let mut bob = ChatEngine::new(
            "bob".into(),
            ChatIdentity::import(&bob_export).unwrap(),
            ChatStore::open(&bob_path).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        let mut queue: VecDeque<(bool, OutboundPacket)> = VecDeque::new();
        queue.push_back((true, alice.open("bob").unwrap()));
        queue.push_back((false, bob.open("alice").unwrap()));
        rounds = 0;
        while let Some((from_alice, packet)) = queue.pop_front() {
            let replies = if from_alice { bob.receive("alice", &packet.payload, now).unwrap() } else { alice.receive("bob", &packet.payload, now).unwrap() };
            queue.extend(replies.into_iter().map(|reply| (!from_alice, reply)));
            rounds += 1;
            assert!(rounds < 160);
        }
        let delivered = bob.messages("alice", now).unwrap();
        assert_eq!(delivered.len(), 1);
        assert_eq!(delivered[0].text, "sent while offline");
        assert_eq!(alice.messages("bob", now).unwrap()[0].delivery, "delivered");
        assert!(alice.unacknowledged_peers(now).unwrap().is_empty());
    }

    #[test]
    fn clear_and_history_sync_use_bounded_batches() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("alice.sqlite")).unwrap(),
        );
        let mut bob = ChatEngine::new(
            "bob".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("bob.sqlite")).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        let now = EPOCH_TEST_MS * 3;
        let mut handshake: VecDeque<(bool, OutboundPacket)> = VecDeque::new();
        handshake.push_back((true, alice.open("bob").unwrap()));
        let mut rounds = 0;
        while let Some((from_alice, packet)) = handshake.pop_front() {
            let replies = if from_alice { bob.receive("alice", &packet.payload, now).unwrap() } else { alice.receive("bob", &packet.payload, now).unwrap() };
            handshake.extend(replies.into_iter().map(|reply| (!from_alice, reply)));
            rounds += 1;
            assert!(rounds < 80);
        }
        for index in 1..=140 {
            let message = ChatMessage {
                id: format!("{index:032x}"),
                owner_id: "alice".into(),
                conversation_id: "bob".into(),
                sender_id: "alice".into(),
                target_id: "bob".into(),
                kind: "text".into(),
                text: format!("old message {index}"),
                created_at: now.saturating_sub(EPOCH_TEST_MS * 2) + index,
                sequence: index,
                delivery: "pending".into(),
                file: None,
            };
            alice.store.save(&message, now).unwrap();
        }
        let sync = alice.sync_request("bob").unwrap().unwrap();
        let state = bob.receive("alice", &sync.payload, now).unwrap();
        assert_eq!(state.len(), 1);
        let mut synced: VecDeque<OutboundPacket> = alice.receive("bob", &state[0].payload, now).unwrap().into();
        let mut batch_count = 0;
        let mut ack_count = 0;
        rounds = 0;
        while let Some(packet) = synced.pop_front() {
            let inner: Value = serde_json::from_str(packet.direct.as_deref().unwrap()).unwrap();
            if inner["type"] == "sync-messages" {
                batch_count += 1;
                assert!(inner["messages"].as_array().unwrap().len() <= 64);
            }
            for reply in bob.receive("alice", &packet.payload, now).unwrap() {
                let inner: Value = serde_json::from_str(reply.direct.as_deref().unwrap()).unwrap();
                if inner["type"] == "ack" {
                    ack_count += 1;
                    assert!(inner["messageIds"].as_array().unwrap().len() <= 64);
                }
                synced.extend(alice.receive("bob", &reply.payload, now).unwrap());
            }
            rounds += 1;
            assert!(rounds < 300);
        }
        assert!(batch_count >= 2 && batch_count < 140);
        assert!(ack_count >= 1 && ack_count < 140);
        assert!(bob.messages("alice", now).unwrap().len() == 140);
        assert!(alice.unacknowledged_peers(now).unwrap().is_empty());
        let cleared = alice.clear_conversation("bob", now).unwrap();
        assert_eq!(cleared.len(), 9);
        for packet in &cleared {
            let inner: Value = serde_json::from_str(packet.direct.as_deref().unwrap()).unwrap();
            assert_eq!(inner["type"], "sync-deletions");
            assert!(inner["messageIds"].as_array().unwrap().len() <= 16);
            bob.receive("alice", &packet.payload, now).unwrap();
        }
        assert!(alice.messages("bob", now).unwrap().is_empty());
        assert!(bob.messages("alice", now).unwrap().is_empty());
    }

    #[test]
    fn incoming_clear_file_only_clears_local_cache_and_disables_auto_cache() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("alice.sqlite")).unwrap(),
        );
        let mut bob = ChatEngine::new(
            "bob".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("bob.sqlite")).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        alice.set_file_root(&root.path().join("alice-cache")).unwrap();
        bob.set_file_root(&root.path().join("bob-cache")).unwrap();
        let now = EPOCH_TEST_MS * 3;
        let open = alice.open("bob").unwrap();
        for reply in bob.receive("alice", &open.payload, now).unwrap() {
            let _ = alice.receive("bob", &reply.payload, now).unwrap();
        }
        let source = root.path().join("photo.png");
        std::fs::write(&source, b"image-bytes").unwrap();
        let staged = alice
            .file_broker()
            .unwrap()
            .stage_cancellable(&source, &CancellationToken::new())
            .unwrap();
        let packets = alice.send_file("bob", staged.info().clone(), now).unwrap();
        staged.commit();
        for packet in packets {
            let _ = bob.receive("alice", &packet.payload, now).unwrap();
        }
        let id = bob.messages("alice", now).unwrap()[0].id.clone();
        assert_eq!(
            bob.pending_auto_cache_images("alice", now, 10 * 1024 * 1024)
                .unwrap(),
            vec![id.clone()]
        );
        let outgoing_packets = bob.clear_file("alice", &id, now).unwrap();
        assert!(outgoing_packets.is_empty());
        let bob_file = bob.messages("alice", now).unwrap().remove(0).file.unwrap();
        assert_eq!(bob_file["transferState"], "missing");
        assert!(bob_file["storedName"].is_null());
        assert!(bob_file["savedPath"].is_null());
        assert_eq!(bob_file["cacheCleared"], true);
        let saved_target = root.path().join("kept-copy.png");
        std::fs::write(&saved_target, b"image-bytes").unwrap();
        let mut with_saved = bob.messages("alice", now).unwrap().remove(0).file.unwrap();
        with_saved["savedPath"] = json!(saved_target.to_string_lossy());
        with_saved["storedName"] = Value::Null;
        bob.store.set_file("bob", "alice", &id, &with_saved, now).unwrap();
        assert!(bob.clear_file("alice", &id, now).unwrap().is_empty());
        assert_eq!(
            bob.saved_path("alice", &id, now).unwrap(),
            Some(saved_target)
        );
        assert!(bob
            .pending_auto_cache_images("alice", now, 10 * 1024 * 1024)
            .unwrap()
            .is_empty());
        let alice_file = alice.messages("bob", now).unwrap().remove(0).file.unwrap();
        assert_eq!(alice_file["transferState"], "available");
        assert!(alice.outgoing_file("bob", &id, now).is_ok());
        assert!(alice.pending_deletions("bob", now).unwrap().is_empty());
        assert!(bob.pending_deletions("alice", now).unwrap().is_empty());
    }

    #[test]
    fn send_file_marks_sent_and_rejects_key_change() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("alice.sqlite")).unwrap(),
        );
        let mut bob = ChatEngine::new(
            "bob".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("bob.sqlite")).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        alice.set_file_root(&root.path().join("alice-cache")).unwrap();
        let now = EPOCH_TEST_MS * 3;
        let open = alice.open("bob").unwrap();
        for reply in bob.receive("alice", &open.payload, now).unwrap() {
            let _ = alice.receive("bob", &reply.payload, now).unwrap();
        }
        let source = root.path().join("pic.png");
        std::fs::write(&source, b"12345").unwrap();
        let staged = alice
            .file_broker()
            .unwrap()
            .stage_cancellable(&source, &CancellationToken::new())
            .unwrap();
        let packets = alice.send_file("bob", staged.info().clone(), now).unwrap();
        staged.commit();
        assert_eq!(packets.len(), 1);
        assert_eq!(alice.messages("bob", now).unwrap()[0].delivery, "sent");
        alice.mark_key_changed("bob", "old".into(), "new".into(), "{}".into());
        let source2 = root.path().join("pic2.png");
        std::fs::write(&source2, b"67890").unwrap();
        let staged2 = alice
            .file_broker()
            .unwrap()
            .stage_cancellable(&source2, &CancellationToken::new())
            .unwrap();
        assert!(matches!(
            alice.send_file("bob", staged2.info().clone(), now + 1),
            Err(ChatError::Identity)
        ));
    }

    #[test]
    fn mark_read_retries_after_key_ready_and_sync_request_emits_read_through() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("alice.sqlite")).unwrap(),
        );
        let mut bob = ChatEngine::new(
            "bob".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("bob.sqlite")).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        let now = EPOCH_TEST_MS * 3;
        let msg = ChatMessage {
            id: "0123456789abcdef0123456789abcdef".into(),
            owner_id: "bob".into(),
            conversation_id: "alice".into(),
            sender_id: "alice".into(),
            target_id: "bob".into(),
            kind: "text".into(),
            text: "hi".into(),
            created_at: now,
            sequence: 1,
            delivery: "delivered".into(),
            file: None,
        };
        bob.store.save(&msg, now).unwrap();
        assert!(bob.mark_read("alice", now).unwrap().is_empty());
        assert_eq!(bob.pending_offline_read_sequence("alice", now).unwrap(), Some(1));
        let open = alice.open("bob").unwrap();
        for reply in bob.receive("alice", &open.payload, now).unwrap() {
            let _ = alice.receive("bob", &reply.payload, now).unwrap();
        }
        let read_packets = bob.mark_read("alice", now).unwrap();
        assert_eq!(read_packets.len(), 1);
        let read_inner: Value = serde_json::from_str(read_packets[0].direct.as_deref().unwrap()).unwrap();
        assert_eq!(read_inner["type"], "read-through");
        assert_eq!(read_inner["sequence"], 1);
        assert!(bob.pending_offline_read_sequence("alice", now).unwrap().is_none());
        let sync = alice.sync_request("bob").unwrap().unwrap();
        let sync_replies = bob.receive("alice", &sync.payload, now).unwrap();
        assert!(sync_replies.iter().any(|packet| {
            serde_json::from_str::<Value>(packet.direct.as_deref().unwrap())
                .is_ok_and(|inner| inner["type"] == "read-through" && inner["sequence"] == 1)
        }));
    }

    #[test]
    fn transport_unavailable_marks_download_failed_not_deleted() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("alice.sqlite")).unwrap(),
        );
        let mut bob = ChatEngine::new(
            "bob".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("bob.sqlite")).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        alice.set_file_root(&root.path().join("alice-cache")).unwrap();
        bob.set_file_root(&root.path().join("bob-cache")).unwrap();
        let now = EPOCH_TEST_MS * 3;
        let open = alice.open("bob").unwrap();
        for reply in bob.receive("alice", &open.payload, now).unwrap() {
            let _ = alice.receive("bob", &reply.payload, now).unwrap();
        }
        let source = root.path().join("doc.bin");
        std::fs::write(&source, b"binary").unwrap();
        let staged = alice
            .file_broker()
            .unwrap()
            .stage_cancellable(&source, &CancellationToken::new())
            .unwrap();
        let packets = alice.send_file("bob", staged.info().clone(), now).unwrap();
        staged.commit();
        for packet in packets {
            let _ = bob.receive("alice", &packet.payload, now).unwrap();
        }
        let id = bob.messages("alice", now).unwrap()[0].id.clone();
        let _ = bob.request_file("alice", &id, now).unwrap();
        let unavailable = alice.transport_unavailable("bob", &id).unwrap();
        bob.receive("alice", &unavailable.payload, now + 1).unwrap();
        let file = bob.messages("alice", now + 1).unwrap().remove(0).file.unwrap();
        assert_eq!(file["transferState"], "failed");
    }

    #[test]
    fn sync_request_recovers_dropped_message_with_colliding_sequence() {
        let root = tempfile::tempdir().unwrap();
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("alice.sqlite")).unwrap(),
        );
        let mut bob = ChatEngine::new(
            "bob".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("bob.sqlite")).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        let now = EPOCH_TEST_MS * 3;
        let open = alice.open("bob").unwrap();
        for reply in bob.receive("alice", &open.payload, now).unwrap() {
            let _ = alice.receive("bob", &reply.payload, now).unwrap();
        }
        alice.store.save(&ChatMessage {
            id: "a1000000000000000000000000000001".into(),
            owner_id: "alice".into(),
            conversation_id: "bob".into(),
            sender_id: "alice".into(),
            target_id: "bob".into(),
            kind: "text".into(),
            text: "alice seq 1".into(),
            created_at: now,
            sequence: 1,
            delivery: "delivered".into(),
            file: None,
        }, now).unwrap();
        bob.store.save(&ChatMessage {
            id: "b1000000000000000000000000000001".into(),
            owner_id: "bob".into(),
            conversation_id: "alice".into(),
            sender_id: "bob".into(),
            target_id: "alice".into(),
            kind: "text".into(),
            text: "bob dropped seq 1".into(),
            created_at: now,
            sequence: 1,
            delivery: "sent".into(),
            file: None,
        }, now).unwrap();
        bob.store.save(&ChatMessage {
            id: "b2000000000000000000000000000002".into(),
            owner_id: "bob".into(),
            conversation_id: "alice".into(),
            sender_id: "bob".into(),
            target_id: "alice".into(),
            kind: "text".into(),
            text: "bob seq 2".into(),
            created_at: now + 1,
            sequence: 2,
            delivery: "delivered".into(),
            file: None,
        }, now + 1).unwrap();
        alice.store.save(&ChatMessage {
            id: "b2000000000000000000000000000002".into(),
            owner_id: "alice".into(),
            conversation_id: "bob".into(),
            sender_id: "bob".into(),
            target_id: "alice".into(),
            kind: "text".into(),
            text: "bob seq 2".into(),
            created_at: now + 1,
            sequence: 2,
            delivery: "delivered".into(),
            file: None,
        }, now + 1).unwrap();
        let sync = bob.sync_request("alice").unwrap().unwrap();
        let state = alice.receive("bob", &sync.payload, now + 2).unwrap();
        let replies = bob.receive("alice", &state[0].payload, now + 2).unwrap();
        let resent_ids: Vec<String> = replies
            .iter()
            .filter_map(|packet| serde_json::from_str::<Value>(packet.direct.as_deref().unwrap()).ok())
            .filter(|inner| inner["type"] == "sync-messages")
            .flat_map(|inner| {
                inner["messages"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|msg| msg["id"].as_str().map(str::to_owned))
            })
            .collect();
        assert_eq!(resent_ids, vec!["b1000000000000000000000000000001".to_string()]);
        for packet in replies {
            for ack in alice.receive("bob", &packet.payload, now + 2).unwrap() {
                let _ = bob.receive("alice", &ack.payload, now + 2).unwrap();
            }
        }
        assert!(alice
            .messages("bob", now + 2)
            .unwrap()
            .iter()
            .any(|message| message.id == "b1000000000000000000000000000001"));
        assert_eq!(
            bob.messages("alice", now + 2)
                .unwrap()
                .iter()
                .find(|message| message.id == "b1000000000000000000000000000001")
                .unwrap()
                .delivery,
            "delivered"
        );
    }
}
