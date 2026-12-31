use crate::chat::{ChatEngine, ChatError, FileProgressReceipt, OutboundPacket};
use crate::chat_store::ChatMessage;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_MESSAGES: usize = 2048;
pub const MAX_PRESENTATION_BYTES: usize = 8 * 1024 * 1024;
const MAX_INTEGER: i64 = 9_007_199_254_740_991;

fn identifier(value: &str) -> bool {
    !value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ChatAction {
    Ready {},
    Read { peer: String },
    Open { peer: String },
    SendText { peer: String, text: String },
    MarkRead { peer: String },
    Delete { peer: String, id: String },
    Clear { peer: String },
    RepinKey { peer: String },
}

impl ChatAction {
    pub fn valid(&self) -> bool {
        match self {
            Self::Ready {} => true,
            Self::Read { peer }
            | Self::Open { peer }
            | Self::MarkRead { peer }
            | Self::Clear { peer }
            | Self::RepinKey { peer } => identifier(peer),
            Self::SendText { peer, text } => {
                identifier(peer) && !text.trim().is_empty() && text.encode_utf16().count() <= 4000
            }
            Self::Delete { peer, id } => identifier(peer) && identifier(id) && id.len() <= 512,
        }
    }

    pub fn peer(&self) -> Option<&str> {
        match self {
            Self::Ready {} => None,
            Self::Read { peer }
            | Self::Open { peer }
            | Self::SendText { peer, .. }
            | Self::MarkRead { peer }
            | Self::Delete { peer, .. }
            | Self::Clear { peer }
            | Self::RepinKey { peer } => Some(peer),
        }
    }

    #[cfg(test)]
    pub(in crate::shell) fn execute(
        self,
        engine: &mut ChatEngine,
        owner: &str,
        now: i64,
    ) -> Result<(ChatResult, Vec<OutboundPacket>), ChatError> {
        self.execute_with_presence(engine, owner, now, true)
    }

    pub(in crate::shell) fn execute_with_presence(
        self,
        engine: &mut ChatEngine,
        owner: &str,
        now: i64,
        peer_online: bool,
    ) -> Result<(ChatResult, Vec<OutboundPacket>), ChatError> {
        if !self.valid() || engine.owner() != owner {
            return Err(ChatError::Packet);
        }
        let Some(peer) = self.peer().map(str::to_owned) else {
            return Ok((
                ChatResult::Ready {
                    owner: owner.into(),
                },
                Vec::new(),
            ));
        };
        if !engine.is_friend(&peer) {
            return Err(ChatError::Packet);
        }
        if engine.key_changed(&peer)
            && !matches!(self, Self::RepinKey { .. } | Self::Read { .. } | Self::MarkRead { .. } | Self::Open { .. })
        {
            return Err(ChatError::Identity);
        }
        let before = engine.messages_bounded(&peer, now, MAX_MESSAGES)?;
        ChatView::from_messages(owner, &peer, before)?;
        let packets = match self {
            Self::Read { .. } => {
                if !engine.key_changed(&peer) {
                    let _ = engine.ensure_peer_key_from_store(&peer);
                }
                Vec::new()
            }
            Self::Open { .. } => {
                if engine.key_changed(&peer) {
                    Vec::new()
                } else {
                    let _ = engine.ensure_peer_key_from_store(&peer);
                    let mut packets = vec![engine.open(&peer)?];
                    if let Some(packet) = engine.sync_request(&peer)? {
                        packets.push(packet);
                    }
                    packets.extend(engine.pending_deletions(&peer, now)?);
                    packets
                }
            }
            Self::SendText { text, .. } => engine.send_text_for_delivery(&peer, &text, now, peer_online)?,
            Self::MarkRead { .. } => engine.mark_read(&peer, now)?,
            Self::Delete { id, .. } => engine.remove(&peer, &id, now)?,
            Self::Clear { .. } => engine.clear_conversation(&peer, now)?,
            Self::RepinKey { .. } => {
                engine.confirm_key_change(&peer)?;
                let mut packets = vec![engine.open(&peer)?];
                if let Some(packet) = engine.sync_request(&peer)? {
                    packets.push(packet);
                }
                packets.extend(engine.pending_deletions(&peer, now)?);
                packets
            }
            Self::Ready {} => unreachable!(),
        };
        let messages = engine.messages_bounded(&peer, now, MAX_MESSAGES)?;
        let view = ChatView::from_messages(owner, &peer, messages)?.bind_progress(engine);
        Ok((ChatResult::View(Box::new(view)), packets))
    }
}

pub enum ChatResult {
    Ready { owner: String },
    View(Box<ChatView>),
    FileCancelled,
    FilePreview { data_url: String },
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChatFile {
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub stored_name: Option<String>,
    pub saved_path: Option<String>,
    pub source_available: bool,
    pub transfer_state: String,
    pub progress: f64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cache_cleared: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub owner_id: String,
    pub conversation_id: String,
    pub sender_id: String,
    pub target_id: String,
    pub kind: String,
    pub text: String,
    pub created_at: i64,
    pub sequence: i64,
    pub delivery: String,
    pub file: Option<ChatFile>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChatView {
    pub owner: String,
    pub peer: String,
    pub messages: Vec<Message>,
    pub connected: bool,
    pub route: &'static str,
    pub own_key_fingerprint: Option<String>,
    pub key_fingerprint: Option<String>,
    pub key_changed: bool,
    pub previous_key_fingerprint: Option<String>,
    pub pending_key_fingerprint: Option<String>,
    #[serde(skip)]
    file_progress: Vec<FileProgressReceipt>,
}

struct Budget(usize);

impl std::io::Write for Budget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| std::io::Error::other("chat-presentation-too-large"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl ChatView {
    pub fn from_engine(engine: &ChatEngine, peer: &str, now: i64) -> Result<Self, ChatError> {
        Self::from_messages(
            engine.owner(),
            peer,
            engine.messages_bounded(peer, now, MAX_MESSAGES)?,
        )
        .map(|view| view.bind_progress(engine))
    }

    pub fn valid(&self) -> bool {
        identifier(&self.owner)
            && identifier(&self.peer)
            && self.owner != self.peer
            && self.messages.len() <= MAX_MESSAGES
            && ["p2p", "turn", "signalr", "offline", "unknown"].contains(&self.route)
            && (self.connected || matches!(self.route, "unknown" | "offline"))
            && self.messages.iter().all(|message| {
                identifier(&message.id)
                    && message.id.len() <= 512
                    && message.owner_id == self.owner
                    && message.conversation_id == self.peer
                    && ((message.sender_id == self.owner && message.target_id == self.peer)
                        || (message.sender_id == self.peer && message.target_id == self.owner))
                    && (0..=MAX_INTEGER).contains(&message.created_at)
                    && (0..=MAX_INTEGER).contains(&message.sequence)
                    && ["pending", "sent", "delivered", "read", "failed"]
                        .contains(&message.delivery.as_str())
                    && message.text.encode_utf16().count() <= 4000
                    && match (message.kind.as_str(), &message.file) {
                        ("text", None) => true,
                        ("file", Some(file)) => {
                            message.text.is_empty()
                                && identifier(&file.name)
                                && file.size > 0
                                && file.size <= MAX_INTEGER as u64
                                && file.sha256.len() == 64
                                && file.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
                                && file.stored_name.as_ref().is_none_or(|token| {
                                    *token == format!("native-cache:{}", message.id)
                                })
                                && file.saved_path.as_ref().is_none_or(|token| {
                                    *token == format!("native-saved:{}", message.id)
                                })
                                && ["available", "missing", "transferring", "failed", "deleted", "sender-offline"]
                                    .contains(&file.transfer_state.as_str())
                                && file.progress.is_finite()
                                && (0.0..=1.0).contains(&file.progress)
                        }
                        _ => false,
                    }
            })
            && self
                .messages
                .iter()
                .map(|message| &message.id)
                .collect::<BTreeSet<_>>()
                .len()
                == self.messages.len()
            && serde_json::to_writer(Budget(MAX_PRESENTATION_BYTES), self).is_ok()
    }

    pub fn from_messages(
        owner: &str,
        peer: &str,
        messages: Vec<ChatMessage>,
    ) -> Result<Self, ChatError> {
        if !identifier(owner) || !identifier(peer) || owner == peer || messages.len() > MAX_MESSAGES
        {
            return Err(ChatError::Packet);
        }
        let mut ids = BTreeSet::new();
        let messages = messages
            .into_iter()
            .map(|message| {
                if message.owner_id != owner
                    || message.conversation_id != peer
                    || !identifier(&message.id)
                    || message.id.len() > 512
                    || !ids.insert(message.id.clone())
                    || !((message.sender_id == owner && message.target_id == peer)
                        || (message.sender_id == peer && message.target_id == owner))
                    || !(0..=MAX_INTEGER).contains(&message.created_at)
                    || !(0..=MAX_INTEGER).contains(&message.sequence)
                    || !["pending", "sent", "delivered", "read", "failed"]
                        .contains(&message.delivery.as_str())
                    || message.text.encode_utf16().count() > 4000
                {
                    return Err(ChatError::Packet);
                }
                let file = match (message.kind.as_str(), message.file) {
                    ("text", None) => None,
                    ("file", Some(file)) if message.text.is_empty() => {
                        let name = file["name"]
                            .as_str()
                            .filter(|name| {
                                !name.is_empty()
                                    && name.len() <= 4096
                                    && !name.chars().any(char::is_control)
                            })
                            .ok_or(ChatError::Packet)?;
                        let size = file["size"]
                            .as_u64()
                            .filter(|size| *size > 0 && *size <= MAX_INTEGER as u64)
                            .ok_or(ChatError::Packet)?;
                        let sha256 = file["sha256"]
                            .as_str()
                            .filter(|hash| {
                                hash.len() == 64
                                    && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                            })
                            .ok_or(ChatError::Packet)?;
                        let stored = match &file["storedName"] {
                            serde_json::Value::Null => None,
                            serde_json::Value::String(name)
                                if crate::chat_store::valid_stored_name(name) =>
                            {
                                Some(format!("native-cache:{}", message.id))
                            }
                            _ => return Err(ChatError::Packet),
                        };
                        let saved = match &file["savedPath"] {
                            serde_json::Value::Null => None,
                            serde_json::Value::String(path)
                                if !path.is_empty() && path.len() <= 32768 =>
                            {
                                Some(format!("native-saved:{}", message.id))
                            }
                            _ => return Err(ChatError::Packet),
                        };
                        let transfer_state = file["transferState"]
                            .as_str()
                            .filter(|state| {
                                ["available", "missing", "transferring", "failed", "deleted", "sender-offline"]
                                    .contains(state)
                            })
                            .ok_or(ChatError::Packet)?;
                        let progress = file["progress"]
                            .as_f64()
                            .filter(|progress| {
                                progress.is_finite() && (0.0..=1.0).contains(progress)
                            })
                            .ok_or(ChatError::Packet)?;
                        Some(ChatFile {
                            name: name.into(),
                            size,
                            sha256: sha256.into(),
                            stored_name: stored,
                            saved_path: saved,
                            source_available: file["sourceAvailable"]
                                .as_bool()
                                .ok_or(ChatError::Packet)?,
                            transfer_state: transfer_state.into(),
                            progress,
                            cache_cleared: file["cacheCleared"].as_bool().unwrap_or(false),
                        })
                    }
                    _ => return Err(ChatError::Packet),
                };
                Ok(Message {
                    id: message.id,
                    owner_id: message.owner_id,
                    conversation_id: message.conversation_id,
                    sender_id: message.sender_id,
                    target_id: message.target_id,
                    kind: message.kind,
                    text: message.text,
                    created_at: message.created_at,
                    sequence: message.sequence,
                    delivery: message.delivery,
                    file,
                })
            })
            .collect::<Result<Vec<_>, ChatError>>()?;
        let view = Self {
            owner: owner.into(),
            peer: peer.into(),
            messages,
            connected: false,
            route: "unknown",
            own_key_fingerprint: None,
            key_fingerprint: None,
            key_changed: false,
            previous_key_fingerprint: None,
            pending_key_fingerprint: None,
            file_progress: Vec::new(),
        };
        serde_json::to_writer(Budget(MAX_PRESENTATION_BYTES), &view)
            .map_err(|_| ChatError::Packet)?;
        Ok(view)
    }

    pub(in crate::shell) fn connection(&mut self, direct: bool, relay_only: bool, relay: bool) {
        self.connected = direct || relay;
        self.route = if direct {
            if relay_only { "turn" } else { "p2p" }
        } else if relay {
            "signalr"
        } else {
            "unknown"
        };
    }

    pub(in crate::shell) fn bind_progress(mut self, engine: &ChatEngine) -> Self {
        if self.owner == engine.owner() {
            self.own_key_fingerprint = engine.identity_fingerprint().ok();
            self.key_fingerprint = engine.key_fingerprint(&self.peer).ok().flatten();
            if let Some((previous, pending)) = engine.key_change(&self.peer) {
                self.key_changed = true;
                self.previous_key_fingerprint = Some(previous.to_string());
                self.pending_key_fingerprint = Some(pending.to_string());
                self.key_fingerprint = Some(pending.to_string());
            }
            self.file_progress = self
                .messages
                .iter()
                .filter(|message| {
                    message.sender_id == self.peer
                        && message
                            .file
                            .as_ref()
                            .is_some_and(|file| file.transfer_state == "transferring")
                })
                .filter_map(|message| engine.file_progress(&self.peer, &message.id))
                .collect();
        }
        self
    }

    pub fn accepts_progress(&self, receipt: &FileProgressReceipt) -> bool {
        receipt.current()
            && receipt.owner() == self.owner
            && receipt.peer() == self.peer
            && self
                .file_progress
                .iter()
                .any(|original| original.same_download(receipt))
    }
}

impl From<ChatError> for super::Error {
    fn from(error: ChatError) -> Self {
        match error {
            ChatError::Storage => Self::ChatStorage,
            ChatError::Packet => Self::ChatUnavailable,
            ChatError::Identity => Self::ChatIdentity,
            ChatError::EpochMismatch => Self::ChatEpochMismatch,
            ChatError::ProtocolIncompatible => Self::ChatProtocolIncompatible,
            ChatError::OfflineQueueFull => Self::ChatOfflineQueueFull,
            ChatError::OfflineRecipientUnsupported => Self::ChatOfflineRecipientUnsupported,
        }
    }
}
