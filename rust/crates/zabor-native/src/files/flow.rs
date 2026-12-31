use super::{decode_frame, random_id, ChunkHeader, FileError};
use crate::media::PeerLifetime;
use libwebrtc::data_channel::{DataChannel, DataChannelState};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tokio::sync::{oneshot, Notify};
use tokio_util::sync::CancellationToken;

const PREFIX: &[u8] = b"\0\0\0\0ZBFC\x01";
const MAX_RECEIPT: usize = 64 * 1024;
const MAX_TRANSFERS: usize = 8;
pub(crate) const MAX_INFLIGHT: usize = 16;
pub(crate) const MAX_CHUNK_BYTES: usize = 192 * 1024;
pub(crate) const DEFAULT_MAX_MESSAGE_SIZE: usize = 64 * 1024;

pub(crate) fn clamped_chunk_bytes(negotiated_max_message_size: usize, header_bytes: usize) -> Result<usize, FileError> {
    if header_bytes >= negotiated_max_message_size {
        return Err(FileError);
    }
    Ok(MAX_CHUNK_BYTES.min(negotiated_max_message_size - header_bytes))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Receipt {
    sender_id: String,
    target_id: String,
    message_id: String,
    transfer_id: String,
    credit_id: String,
    phase: Phase,
    offset: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Phase {
    Begin,
    Chunk,
    Complete,
}

impl Receipt {
    fn from_frame(header: &ChunkHeader, bytes: usize, credit_id: &str) -> Result<Self, FileError> {
        if header.version != 1
            || ![&header.sender_id, &header.target_id]
                .iter()
                .all(|id| valid_id(id, 4096))
            || ![&header.message_id, &header.transfer_id]
                .iter()
                .all(|id| valid_id(id, 128))
            || credit_id.len() != 32
            || !credit_id.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(FileError);
        }
        let (phase, offset) = match header.kind.as_str() {
            "file-begin" if header.offset.is_none() && bytes == 0 => (Phase::Begin, 0),
            "file-chunk" if bytes > 0 && bytes <= 192 * 1024 => (
                Phase::Chunk,
                header
                    .offset
                    .and_then(|offset| offset.checked_add(bytes as u64))
                    .ok_or(FileError)?,
            ),
            "file-complete" if header.offset.is_none() && bytes == 0 => (Phase::Complete, 0),
            _ => return Err(FileError),
        };
        Ok(Self {
            sender_id: header.target_id.clone(),
            target_id: header.sender_id.clone(),
            message_id: header.message_id.clone(),
            transfer_id: header.transfer_id.clone(),
            credit_id: credit_id.into(),
            phase,
            offset,
        })
    }
}

fn valid_id(id: &str, limit: usize) -> bool {
    !id.is_empty() && id.len() <= limit && !id.chars().any(char::is_control)
}

fn frame_receipt(frame: &[u8]) -> Result<Receipt, FileError> {
    let (header, data) = decode_frame(frame)?;
    let length = u32::from_be_bytes(frame[..4].try_into().map_err(|_| FileError)?) as usize;
    let value: serde_json::Value =
        serde_json::from_slice(&frame[4..4 + length]).map_err(|_| FileError)?;
    if value.get("receiveCredit") != Some(&serde_json::json!(1)) {
        return Err(FileError);
    }
    Receipt::from_frame(
        &header,
        data.len(),
        value["creditId"].as_str().ok_or(FileError)?,
    )
}

#[derive(Clone, Copy)]
enum Progress {
    Begin,
    Receiving(u64),
    Complete,
    Aborted,
}

struct Transfer {
    identity: Arc<()>,
    owner: String,
    peer: String,
    message: String,
    size: u64,
    progress: Progress,
    sent: Progress,
    credit_id: String,
    expected: Vec<(Receipt, oneshot::Sender<()>)>,
}

pub(crate) struct Credits {
    owner: String,
    peer: String,
    lifetime: PeerLifetime,
    active: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    stop: CancellationToken,
    changed: Arc<Notify>,
    transfers: Mutex<BTreeMap<String, Transfer>>,
}

impl Credits {
    pub(crate) fn new(
        owner: String,
        peer: String,
        lifetime: PeerLifetime,
        active: Arc<AtomicBool>,
        failed: Arc<AtomicBool>,
        stop: &CancellationToken,
        changed: Arc<Notify>,
    ) -> Arc<Self> {
        Arc::new(Self {
            owner,
            peer,
            lifetime,
            active,
            failed,
            stop: stop.child_token(),
            changed,
            transfers: Mutex::new(BTreeMap::new()),
        })
    }

    fn current(&self) -> bool {
        !self.stop.is_cancelled()
            && self.lifetime.is_alive()
            && self.active.load(Ordering::Acquire)
            && !self.failed.load(Ordering::Acquire)
    }

    pub(crate) fn close(&self) {
        self.stop.cancel();
        self.changed.notify_one();
    }

    pub(crate) fn begin(
        self: &Arc<Self>,
        header: &ChunkHeader,
        size: u64,
    ) -> Result<Permit, FileError> {
        let credit_id = random_id()?;
        let receipt = Receipt::from_frame(header, 0, &credit_id)?;
        if receipt.phase != Phase::Begin
            || header.sender_id != self.owner
            || header.target_id != self.peer
        {
            return Err(FileError);
        }
        let mut transfers = self.transfers.lock().map_err(|_| FileError)?;
        if !self.current()
            || transfers.len() >= MAX_TRANSFERS
            || transfers.contains_key(&header.transfer_id)
        {
            return Err(FileError);
        }
        let identity = Arc::new(());
        transfers.insert(
            header.transfer_id.clone(),
            Transfer {
                identity: identity.clone(),
                owner: header.sender_id.clone(),
                peer: header.target_id.clone(),
                message: header.message_id.clone(),
                size,
                progress: Progress::Begin,
                sent: Progress::Begin,
                credit_id: credit_id.clone(),
                expected: Vec::new(),
            },
        );
        Ok(Permit {
            credits: self.clone(),
            transfer: header.transfer_id.clone(),
            credit_id,
            identity,
        })
    }

    pub(crate) fn receive(&self, bytes: &[u8]) -> bool {
        let Some(bytes) = bytes.strip_prefix(PREFIX) else {
            return false;
        };
        if bytes.len() > MAX_RECEIPT || !self.current() {
            return true;
        }
        let Ok(receipt) = serde_json::from_slice::<Receipt>(bytes) else {
            return true;
        };
        let Ok(mut transfers) = self.transfers.lock() else {
            self.close();
            return true;
        };
        if !self.current() {
            return true;
        }
        if let Some(transfer) = transfers.get_mut(&receipt.transfer_id) {
            if transfer
                .expected
                .first()
                .is_some_and(|(expected, _)| expected == &receipt)
            {
                let (receipt, sender) = transfer.expected.remove(0);
                if sender.send(()).is_ok() {
                    transfer.progress = match receipt.phase {
                        Phase::Begin => Progress::Receiving(0),
                        Phase::Chunk => Progress::Receiving(receipt.offset),
                        Phase::Complete => Progress::Complete,
                    };
                } else {
                    transfer.progress = Progress::Aborted;
                    transfer.sent = Progress::Aborted;
                    transfer.expected.clear();
                }
            }
        }
        true
    }

    pub(crate) fn consumption(
        self: &Arc<Self>,
        channel: DataChannel,
        frame: &[u8],
    ) -> Option<Consumed> {
        if !self.current() {
            return None;
        }
        let receipt = frame_receipt(frame).ok()?;
        if receipt.sender_id != self.owner || receipt.target_id != self.peer {
            return None;
        }
        Some(Consumed {
            credits: self.clone(),
            channel,
            receipt,
        })
    }

    pub(crate) fn accepts(&self, frame: &[u8]) -> bool {
        self.current()
            && frame_receipt(frame).is_ok_and(|receipt| {
                receipt.sender_id == self.owner && receipt.target_id == self.peer
            })
    }
}

pub(crate) struct SendChannel {
    pub(crate) channel: DataChannel,
    pub(crate) credits: Arc<Credits>,
    pub(crate) max_message_size: Option<usize>,
}

pub(crate) struct Permit {
    credits: Arc<Credits>,
    transfer: String,
    credit_id: String,
    identity: Arc<()>,
}

impl Permit {
    #[cfg(test)]
    pub(crate) fn expect(
        &self,
        header: &ChunkHeader,
        bytes: usize,
    ) -> Result<oneshot::Receiver<()>, FileError> {
        let mut transfers = self.credits.transfers.lock().map_err(|_| FileError)?;
        let transfer = transfers.get_mut(&self.transfer).ok_or(FileError)?;
        if !transfer.expected.is_empty() {
            return Err(FileError);
        }
        self.expect_frame(transfer, header, bytes)
    }

    pub(crate) fn expect_pipelined(
        &self,
        header: &ChunkHeader,
        bytes: usize,
    ) -> Result<oneshot::Receiver<()>, FileError> {
        let mut transfers = self.credits.transfers.lock().map_err(|_| FileError)?;
        let transfer = transfers.get_mut(&self.transfer).ok_or(FileError)?;
        if transfer.expected.len() >= MAX_INFLIGHT {
            return Err(FileError);
        }
        self.expect_frame(transfer, header, bytes)
    }

    fn expect_frame(
        &self,
        transfer: &mut Transfer,
        header: &ChunkHeader,
        bytes: usize,
    ) -> Result<oneshot::Receiver<()>, FileError> {
        let expected = Receipt::from_frame(header, bytes, &self.credit_id)?;
        if !self.credits.current()
            || !Arc::ptr_eq(&self.identity, &transfer.identity)
            || header.transfer_id != self.transfer
            || header.sender_id != transfer.owner
            || header.target_id != transfer.peer
            || header.message_id != transfer.message
            || transfer.credit_id != self.credit_id
        {
            return Err(FileError);
        }
        match (transfer.sent, expected.phase) {
            (Progress::Begin, Phase::Begin) => {
                transfer.sent = Progress::Receiving(0);
            }
            (Progress::Receiving(offset), Phase::Chunk)
                if header.offset == Some(offset) && expected.offset <= transfer.size =>
            {
                transfer.sent = Progress::Receiving(expected.offset);
            }
            (Progress::Receiving(offset), Phase::Complete) if offset == transfer.size => {
                transfer.sent = Progress::Complete;
            }
            _ => return Err(FileError),
        }
        let (sender, receiver) = oneshot::channel();
        transfer.expected.push((expected, sender));
        Ok(receiver)
    }

    pub(crate) async fn wait(
        &self,
        receipt: oneshot::Receiver<()>,
        stop: &CancellationToken,
    ) -> Result<(), FileError> {
        tokio::select! {
            biased;
            _ = stop.cancelled() => Err(FileError),
            _ = self.credits.stop.cancelled() => Err(FileError),
            _ = self.credits.lifetime.cancelled() => Err(FileError),
            result = tokio::time::timeout(Duration::from_secs(30), receipt) => {
                match result {
                    Ok(Ok(())) if self.credits.current() && !stop.is_cancelled() => Ok(()),
                    _ => Err(FileError),
                }
            }
        }
    }

    pub(crate) fn encode(&self, header: &ChunkHeader, bytes: &[u8]) -> Result<Vec<u8>, FileError> {
        encode(header, bytes, &self.credit_id)
    }

    pub(crate) fn encoded_header_len(&self, header: &ChunkHeader) -> Result<usize, FileError> {
        let mut value = serde_json::to_value(header).map_err(|_| FileError)?;
        value["receiveCredit"] = serde_json::json!(1);
        value["creditId"] = serde_json::json!(&self.credit_id);
        let json = serde_json::to_vec(&value).map_err(|_| FileError)?;
        if json.len() > 64 * 1024 {
            return Err(FileError);
        }
        Ok(4 + json.len())
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Ok(mut transfers) = self.credits.transfers.lock() {
            if transfers
                .get(&self.transfer)
                .is_some_and(|transfer| Arc::ptr_eq(&transfer.identity, &self.identity))
            {
                transfers.remove(&self.transfer);
            }
        } else {
            self.credits.close();
        }
    }
}

pub(crate) struct Consumed {
    credits: Arc<Credits>,
    channel: DataChannel,
    receipt: Receipt,
}

impl Consumed {
    pub(crate) fn send(self) -> Result<(), FileError> {
        if !self.credits.current() || self.channel.state() != DataChannelState::Open {
            return Err(FileError);
        }
        let mut bytes = PREFIX.to_vec();
        let value = serde_json::to_vec(&self.receipt).map_err(|_| FileError)?;
        if value.len() > MAX_RECEIPT {
            return Err(FileError);
        }
        bytes.extend(value);
        self.credits
            .lifetime
            .commit(|| {
                if !self.credits.current() {
                    return Err(FileError);
                }
                self.channel.send(&bytes, true).map_err(|_| {
                    self.credits.failed.store(true, Ordering::Release);
                    self.credits.close();
                    FileError
                })
            })
            .unwrap_or(Err(FileError))
    }
}

fn encode(header: &ChunkHeader, bytes: &[u8], credit_id: &str) -> Result<Vec<u8>, FileError> {
    Receipt::from_frame(header, bytes.len(), credit_id)?;
    let mut value = serde_json::to_value(header).map_err(|_| FileError)?;
    value["receiveCredit"] = serde_json::json!(1);
    value["creditId"] = serde_json::json!(credit_id);
    let json = serde_json::to_vec(&value).map_err(|_| FileError)?;
    if json.len() > 64 * 1024 || bytes.len() > 192 * 1024 {
        return Err(FileError);
    }
    let mut frame = Vec::with_capacity(4 + json.len() + bytes.len());
    frame.extend_from_slice(&(json.len() as u32).to_be_bytes());
    frame.extend(json);
    frame.extend_from_slice(bytes);
    Ok(frame)
}

#[cfg(test)]
#[path = "flow_tests.rs"]
mod tests;
