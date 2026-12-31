use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreErrorKind {
    StorageLocked,
    StorageFull,
    StorageCorrupt,
    KeyChanged,
    EpochMismatch,
    ProtocolIncompatible,
    OfflineQueueFull,
    OfflineRecipientUnsupported,
}

impl StoreErrorKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::StorageLocked => "storage_locked",
            Self::StorageFull => "storage_full",
            Self::StorageCorrupt => "storage_corrupt",
            Self::KeyChanged => "key_changed",
            Self::EpochMismatch => "epoch_mismatch",
            Self::ProtocolIncompatible => "protocol_incompatible",
            Self::OfflineQueueFull => "offline_queue_full",
            Self::OfflineRecipientUnsupported => "offline_recipient_unsupported",
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("chat storage operation failed: {kind:?}")]
pub struct StoreError {
    pub kind: StoreErrorKind,
}

impl StoreError {
    pub fn new(kind: StoreErrorKind) -> Self {
        Self { kind }
    }
    pub fn corrupt() -> Self {
        Self::new(StoreErrorKind::StorageCorrupt)
    }
    pub fn database(error: rusqlite::Error) -> Self {
        match error {
            rusqlite::Error::SqliteFailure(code, _) => match code.code {
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked => {
                    Self::new(StoreErrorKind::StorageLocked)
                }
                rusqlite::ErrorCode::DiskFull => Self::new(StoreErrorKind::StorageFull),
                _ => Self::new(StoreErrorKind::StorageCorrupt),
            },
            _ => Self::new(StoreErrorKind::StorageCorrupt),
        }
    }
}

pub struct ChatStore {
    connection: Connection,
    epoch: String,
    trusted: Option<Connection>,
}

pub fn valid_epoch_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 7
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && matches!(&bytes[5..7], b"01" | b"02" | b"03" | b"04" | b"05" | b"06" | b"07" | b"08" | b"09" | b"10" | b"11" | b"12")
}

pub fn normalize_trusted_fingerprint(value: &str) -> String {
    if !value.starts_with('{') {
        return value.to_string();
    }
    let canonical = crate::chat_crypto::canonical_public_jwk_string(value)
        .map(|key| key.as_str().to_string())
        .unwrap_or_else(|_| value.to_string());
    let digest = Sha256::digest(canonical.as_bytes());
    let mut normalized = String::with_capacity(64);
    for byte in digest {
        normalized.push_str(&format!("{byte:02x}"));
    }
    normalized
}

pub fn epoch_from_file_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let rest = name.strip_prefix("chat-")?.strip_suffix(".sqlite3")?;
    valid_epoch_name(rest).then(|| rest.to_string())
}

pub fn epoch_bounds_ms(epoch: &str) -> Option<(i64, i64)> {
    if !valid_epoch_name(epoch) {
        return None;
    }
    let year: i64 = epoch[..4].parse().ok()?;
    let month: i64 = epoch[5..7].parse().ok()?;
    let start_days = days_from_civil(year, month, 1);
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let end_days = days_from_civil(next_year, next_month, 1);
    Some((start_days * 86_400_000, end_days * 86_400_000))
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn epoch_for_timestamp_ms(timestamp_ms: i64) -> String {
    let days = timestamp_ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(month <= 2);
    let _ = day;
    format!("{year:04}-{month:02}")
}

pub const EPOCH_TEST_MS: i64 = 1_797_292_800_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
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
    pub file: Option<serde_json::Value>,
}

impl ChatStore {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let epoch = epoch_from_file_name(path).unwrap_or_default();
        Self::open_with_epoch(path, &epoch)
    }

    pub fn open_with_epoch(path: &Path, epoch: &str) -> Result<Self, StoreError> {
        if !epoch.is_empty() && !valid_epoch_name(epoch) {
            return Err(StoreError::corrupt());
        }
        let connection = Connection::open(path).map_err(StoreError::database)?;
        connection
            .busy_timeout(std::time::Duration::from_secs(2))
            .map_err(StoreError::database)?;
        connection.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; CREATE TABLE IF NOT EXISTS messages(owner TEXT NOT NULL,id TEXT NOT NULL,conversation TEXT NOT NULL,created INTEGER NOT NULL,sequence INTEGER NOT NULL,body TEXT NOT NULL,epoch TEXT NOT NULL DEFAULT '',PRIMARY KEY(owner,id)); CREATE INDEX IF NOT EXISTS messages_conversation ON messages(owner,conversation,sequence,created);").map_err(StoreError::database)?;
        connection.execute_batch("CREATE TABLE IF NOT EXISTS file_deletions(owner TEXT NOT NULL,peer TEXT NOT NULL,id TEXT NOT NULL,incoming INTEGER NOT NULL,created INTEGER NOT NULL,epoch TEXT NOT NULL DEFAULT '',PRIMARY KEY(owner,peer,id,incoming)); CREATE INDEX IF NOT EXISTS file_deletions_lookup ON file_deletions(owner,peer,incoming); CREATE TABLE IF NOT EXISTS deleted_messages(owner TEXT NOT NULL,peer TEXT NOT NULL,id TEXT NOT NULL,incoming INTEGER NOT NULL,epoch TEXT NOT NULL DEFAULT '',PRIMARY KEY(owner,peer,id,incoming)); CREATE INDEX IF NOT EXISTS deleted_messages_lookup ON deleted_messages(owner,peer,incoming); CREATE TABLE IF NOT EXISTS conversation_state(owner TEXT NOT NULL,peer TEXT NOT NULL,cleared_through_seq INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(owner,peer)); CREATE TABLE IF NOT EXISTS trusted_keys(owner TEXT NOT NULL,peer TEXT NOT NULL,fingerprint TEXT NOT NULL,PRIMARY KEY(owner,peer)); CREATE TABLE IF NOT EXISTS chat_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);").map_err(StoreError::database)?;
        let _ = connection.execute("ALTER TABLE messages ADD COLUMN epoch TEXT NOT NULL DEFAULT ''", []);
        let _ = connection.execute("ALTER TABLE deleted_messages ADD COLUMN epoch TEXT NOT NULL DEFAULT ''", []);
        let _ = connection.execute("ALTER TABLE file_deletions ADD COLUMN epoch TEXT NOT NULL DEFAULT ''", []);
        if !epoch.is_empty() {
            connection.execute("INSERT INTO chat_meta(key,value) VALUES('chat_epoch',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![epoch]).map_err(StoreError::database)?;
        }
        Ok(Self { connection, epoch: epoch.to_string(), trusted: None })
    }

    pub fn open_with_trusted(path: &Path, trusted_path: &Path, epoch: &str) -> Result<Self, StoreError> {
        let mut store = Self::open_with_epoch(path, epoch)?;
        let trusted = Connection::open(trusted_path).map_err(StoreError::database)?;
        trusted.busy_timeout(std::time::Duration::from_secs(2)).map_err(StoreError::database)?;
        trusted.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; CREATE TABLE IF NOT EXISTS trusted_keys(owner TEXT NOT NULL,peer TEXT NOT NULL,fingerprint TEXT NOT NULL,PRIMARY KEY(owner,peer)); CREATE TABLE IF NOT EXISTS chat_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);").map_err(StoreError::database)?;
        if !epoch.is_empty() {
            trusted.execute("INSERT INTO chat_meta(key,value) VALUES('chat_epoch',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![epoch]).map_err(StoreError::database)?;
        }
        store.trusted = Some(trusted);
        Ok(store)
    }

    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    pub fn chat_meta(&self, key: &str) -> Result<Option<String>, StoreError> {
        let connection = self.trusted.as_ref().unwrap_or(&self.connection);
        connection.query_row("SELECT value FROM chat_meta WHERE key=?1", params![key], |row| row.get(0)).optional().map_err(StoreError::database)
    }

    pub fn set_chat_meta(&self, key: &str, value: &str) -> Result<(), StoreError> {
        let connection = self.trusted.as_ref().unwrap_or(&self.connection);
        connection.execute("INSERT INTO chat_meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, value]).map_err(StoreError::database)?;
        Ok(())
    }

    pub fn trusted_fingerprint(&self, owner: &str, peer: &str) -> Result<Option<String>, StoreError> {
        let connection = self.trusted.as_ref().unwrap_or(&self.connection);
        connection.execute_batch("CREATE TABLE IF NOT EXISTS trusted_keys(owner TEXT NOT NULL,peer TEXT NOT NULL,fingerprint TEXT NOT NULL,PRIMARY KEY(owner,peer))").map_err(StoreError::database)?;
        let stored: Option<String> = connection.query_row("SELECT fingerprint FROM trusted_keys WHERE owner=?1 AND peer=?2", params![owner, peer], |row| row.get(0)).optional().map_err(StoreError::database)?;
        if let Some(value) = stored.as_deref().filter(|value| value.starts_with('{')) {
            let normalized = normalize_trusted_fingerprint(value);
            self.replace_peer_key(owner, peer, &normalized)?;
            return Ok(Some(normalized));
        }
        Ok(stored)
    }

    pub fn replace_peer_key(&self, owner: &str, peer: &str, fingerprint: &str) -> Result<(), StoreError> {
        let fingerprint = normalize_trusted_fingerprint(fingerprint);
        let connection = self.trusted.as_ref().unwrap_or(&self.connection);
        connection.execute_batch("CREATE TABLE IF NOT EXISTS trusted_keys(owner TEXT NOT NULL,peer TEXT NOT NULL,fingerprint TEXT NOT NULL,PRIMARY KEY(owner,peer))").map_err(StoreError::database)?;
        connection.execute("INSERT INTO trusted_keys(owner,peer,fingerprint) VALUES(?1,?2,?3) ON CONFLICT(owner,peer) DO UPDATE SET fingerprint=excluded.fingerprint", params![owner, peer, fingerprint]).map_err(StoreError::database)?;
        Ok(())
    }

    fn ensure_trusted_public_key_column(&self) -> Result<(), StoreError> {
        let connection = self.trusted.as_ref().unwrap_or(&self.connection);
        connection.execute_batch("CREATE TABLE IF NOT EXISTS trusted_keys(owner TEXT NOT NULL,peer TEXT NOT NULL,fingerprint TEXT NOT NULL,public_jwk TEXT NOT NULL DEFAULT '',PRIMARY KEY(owner,peer))").map_err(StoreError::database)?;
        let _ = connection.execute("ALTER TABLE trusted_keys ADD COLUMN public_jwk TEXT NOT NULL DEFAULT ''", []);
        Ok(())
    }

    pub fn trusted_public_key(&self, owner: &str, peer: &str) -> Result<Option<String>, StoreError> {
        self.ensure_trusted_public_key_column()?;
        let connection = self.trusted.as_ref().unwrap_or(&self.connection);
        let value = connection.query_row("SELECT public_jwk FROM trusted_keys WHERE owner=?1 AND peer=?2", params![owner, peer], |row| row.get::<_, String>(0)).optional().map_err(StoreError::database)?;
        Ok(value.filter(|jwk| !jwk.is_empty()))
    }

    pub fn all_trusted_public_keys(&self, owner: &str) -> Result<Vec<(String, String)>, StoreError> {
        self.ensure_trusted_public_key_column()?;
        let connection = self.trusted.as_ref().unwrap_or(&self.connection);
        let mut stmt = connection
            .prepare("SELECT peer, public_jwk FROM trusted_keys WHERE owner=?1 AND public_jwk != ''")
            .map_err(StoreError::database)?;
        let rows = stmt
            .query_map(params![owner], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
            .map_err(StoreError::database)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StoreError::database)?);
        }
        Ok(out)
    }

    pub fn accept_peer_bundle(&self, owner: &str, peer: &str, fingerprint: &str, public_jwk: &str) -> Result<bool, StoreError> {
        let fingerprint = normalize_trusted_fingerprint(fingerprint);
        self.ensure_trusted_public_key_column()?;
        let connection = self.trusted.as_ref().unwrap_or(&self.connection);
        connection.execute("INSERT OR IGNORE INTO trusted_keys(owner,peer,fingerprint,public_jwk) VALUES(?1,?2,?3,?4)", params![owner, peer, fingerprint, public_jwk]).map_err(StoreError::database)?;
        let stored = connection.query_row("SELECT fingerprint,public_jwk FROM trusted_keys WHERE owner=?1 AND peer=?2", params![owner, peer], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))).map_err(StoreError::database)?;
        if stored.0 != fingerprint {
            return Ok(false);
        }
        if stored.1 != public_jwk {
            connection.execute("UPDATE trusted_keys SET public_jwk=?1 WHERE owner=?2 AND peer=?3 AND fingerprint=?4", params![public_jwk, owner, peer, fingerprint]).map_err(StoreError::database)?;
        }
        Ok(true)
    }

    pub fn replace_peer_bundle(&self, owner: &str, peer: &str, fingerprint: &str, public_jwk: &str) -> Result<(), StoreError> {
        let fingerprint = normalize_trusted_fingerprint(fingerprint);
        self.ensure_trusted_public_key_column()?;
        let connection = self.trusted.as_ref().unwrap_or(&self.connection);
        connection.execute("INSERT INTO trusted_keys(owner,peer,fingerprint,public_jwk) VALUES(?1,?2,?3,?4) ON CONFLICT(owner,peer) DO UPDATE SET fingerprint=excluded.fingerprint,public_jwk=excluded.public_jwk", params![owner, peer, fingerprint, public_jwk]).map_err(StoreError::database)?;
        Ok(())
    }

    pub fn cleared_through_seq(&self, owner: &str, peer: &str) -> Result<i64, StoreError> {
        self.connection.execute_batch("CREATE TABLE IF NOT EXISTS conversation_state(owner TEXT NOT NULL,peer TEXT NOT NULL,cleared_through_seq INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(owner,peer))").map_err(StoreError::database)?;
        self.connection.query_row("SELECT cleared_through_seq FROM conversation_state WHERE owner=?1 AND peer=?2", params![owner, peer], |row| row.get(0)).optional().map(|value| value.unwrap_or(0)).map_err(StoreError::database)
    }

    pub fn set_cleared_through_seq(&self, owner: &str, peer: &str, sequence: i64) -> Result<(), StoreError> {
        self.connection.execute_batch("CREATE TABLE IF NOT EXISTS conversation_state(owner TEXT NOT NULL,peer TEXT NOT NULL,cleared_through_seq INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(owner,peer))").map_err(StoreError::database)?;
        self.connection.execute("INSERT INTO conversation_state(owner,peer,cleared_through_seq) VALUES(?1,?2,?3) ON CONFLICT(owner,peer) DO UPDATE SET cleared_through_seq=MAX(cleared_through_seq,excluded.cleared_through_seq)", params![owner, peer, sequence]).map_err(StoreError::database)?;
        Ok(())
    }

    pub fn has_deletion(&self, owner: &str, peer: &str, id: &str, incoming: bool) -> Result<bool, StoreError> {
        let found: Option<i64> = self.connection.query_row("SELECT 1 FROM deleted_messages WHERE owner=?1 AND peer=?2 AND id=?3 AND incoming=?4 UNION ALL SELECT 1 FROM file_deletions WHERE owner=?1 AND peer=?2 AND id=?3 AND incoming=?4 LIMIT 1", params![owner, peer, id, incoming], |row| row.get(0)).optional().map_err(StoreError::database)?;
        Ok(found.is_some())
    }

    pub fn save(&self, message: &ChatMessage, _now: i64) -> Result<bool, StoreError> {
        if message.owner_id.is_empty()
            || message.id.is_empty()
            || message.conversation_id.is_empty()
            || message.created_at < 0
            || message.sequence < 0
            || !["text", "file"].contains(&message.kind.as_str())
            || !["pending", "sent", "delivered", "read", "failed"]
                .contains(&message.delivery.as_str())
        {
            return Err(StoreError::corrupt());
        }
        let body = serde_json::to_string(message).map_err(|_| StoreError::corrupt())?;
        if body.len() > 2 * 1024 * 1024 {
            return Err(StoreError::new(StoreErrorKind::StorageFull));
        }
        self.connection.execute("INSERT INTO messages(owner,id,conversation,created,sequence,body,epoch) VALUES(?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(owner,id) DO UPDATE SET conversation=excluded.conversation,created=excluded.created,sequence=excluded.sequence,body=CASE WHEN json_extract(excluded.body,'$.kind')<>'file' THEN excluded.body ELSE json_set(excluded.body,'$.delivery',CASE WHEN json_extract(messages.body,'$.delivery')='read' THEN 'read' ELSE json_extract(excluded.body,'$.delivery') END,'$.file.savedPath',COALESCE(json_extract(messages.body,'$.file.savedPath'),json_extract(excluded.body,'$.file.savedPath')),'$.file.storedName',CASE WHEN json_extract(messages.body,'$.file.storedName') IS NOT NULL THEN json_extract(messages.body,'$.file.storedName') ELSE json_extract(excluded.body,'$.file.storedName') END,'$.file.sourceAvailable',CASE WHEN (CASE WHEN json_extract(messages.body,'$.file.storedName') IS NOT NULL THEN json_extract(messages.body,'$.file.sourceAvailable') ELSE json_extract(excluded.body,'$.file.sourceAvailable') END) THEN json('true') ELSE json('false') END,'$.file.transferState',CASE WHEN json_extract(messages.body,'$.file.storedName') IS NOT NULL THEN json_extract(messages.body,'$.file.transferState') ELSE json_extract(excluded.body,'$.file.transferState') END,'$.file.progress',CASE WHEN json_extract(messages.body,'$.file.storedName') IS NOT NULL THEN json_extract(messages.body,'$.file.progress') ELSE json_extract(excluded.body,'$.file.progress') END) END", params![message.owner_id,message.id,message.conversation_id,message.created_at,message.sequence,body,self.epoch]).map_err(StoreError::database)?;
        Ok(true)
    }

    pub fn conversation(
        &self,
        owner: &str,
        conversation: &str,
        _now: i64,
    ) -> Result<Vec<ChatMessage>, StoreError> {
        let mut query = self.connection.prepare("SELECT body FROM messages WHERE owner=?1 AND conversation=?2 ORDER BY sequence,created,id").map_err(StoreError::database)?;
        let rows = query
            .query_map(params![owner, conversation], |row| row.get::<_, String>(0))
            .map_err(StoreError::database)?;
        rows.map(|row| serde_json::from_str(&row.map_err(StoreError::database)?).map_err(|_| StoreError::corrupt()))
            .collect()
    }

    pub fn delete(&self, owner: &str, id: &str) -> Result<(), StoreError> {
        self.connection
            .execute(
                "DELETE FROM messages WHERE owner=?1 AND id=?2",
                params![owner, id],
            )
            .map_err(StoreError::database)?;
        Ok(())
    }

    pub fn conversation_bounded(
        &self,
        owner: &str,
        conversation: &str,
        _now: i64,
        limit: usize,
    ) -> Result<Vec<ChatMessage>, StoreError> {
        if limit == 0 || limit > 4096 {
            return Err(StoreError::corrupt());
        }
        let mut query = self.connection.prepare("SELECT length(CAST(body AS BLOB)),body FROM messages WHERE owner=?1 AND conversation=?2 ORDER BY sequence DESC,created DESC,id DESC LIMIT ?3").map_err(StoreError::database)?;
        let mut rows = query
            .query(params![owner, conversation, limit])
            .map_err(StoreError::database)?;
        let mut remaining = 8 * 1024 * 1024_usize;
        let mut messages = Vec::new();
        while let Some(row) = rows.next().map_err(StoreError::database)? {
            let bytes = row.get::<_, usize>(0).map_err(StoreError::database)?;
            if bytes > 2 * 1024 * 1024 {
                return Err(StoreError::corrupt());
            }
            if bytes > remaining {
                break;
            }
            remaining -= bytes;
            let body = row.get::<_, String>(1).map_err(StoreError::database)?;
            messages.push(serde_json::from_str(&body).map_err(|_| StoreError::corrupt())?);
        }
        messages.reverse();
        Ok(messages)
    }

    pub fn unacknowledged_peers(
        &self,
        owner: &str,
        _now: i64,
    ) -> Result<Vec<String>, StoreError> {
        let mut query = self
            .connection
            .prepare("SELECT DISTINCT conversation FROM messages WHERE owner=?1 AND json_extract(body,'$.senderId')=?1 AND json_extract(body,'$.delivery') IN ('pending','sent')")
            .map_err(StoreError::database)?;
        let rows = query
            .query_map(params![owner], |row| row.get::<_, String>(0))
            .map_err(StoreError::database)?;
        rows.map(|row| row.map_err(StoreError::database)).collect()
    }

    pub fn pending_deletion_peers(&self, owner: &str, _now: i64) -> Result<Vec<String>, StoreError> {
        self.connection.execute_batch("CREATE TABLE IF NOT EXISTS deleted_messages(owner TEXT NOT NULL,peer TEXT NOT NULL,id TEXT NOT NULL,incoming INTEGER NOT NULL,PRIMARY KEY(owner,peer,id,incoming)); CREATE INDEX IF NOT EXISTS deleted_messages_lookup ON deleted_messages(owner,peer,incoming)").map_err(StoreError::database)?;
        let mut query = self
            .connection
            .prepare("SELECT peer FROM (SELECT peer FROM deleted_messages WHERE owner=?1 AND incoming=0 UNION SELECT peer FROM file_deletions WHERE owner=?1 AND incoming=0) ORDER BY peer")
            .map_err(StoreError::database)?;
        let rows = query
            .query_map(params![owner], |row| row.get::<_, String>(0))
            .map_err(StoreError::database)?;
        rows.map(|row| row.map_err(StoreError::database)).collect()
    }

    pub fn message(
        &self,
        owner: &str,
        peer: &str,
        id: &str,
        _now: i64,
    ) -> Result<Option<ChatMessage>, StoreError> {
        let body: Option<String> = self.connection.query_row("SELECT body FROM messages WHERE owner=?1 AND conversation=?2 AND id=?3", params![owner, peer, id], |row| row.get(0)).optional().map_err(StoreError::database)?;
        body.map(|body| serde_json::from_str(&body).map_err(|_| StoreError::corrupt()))
            .transpose()
    }

    pub fn set_file(
        &self,
        owner: &str,
        peer: &str,
        id: &str,
        file: &serde_json::Value,
        _now: i64,
    ) -> Result<bool, StoreError> {
        let file = serde_json::to_string(file).map_err(|_| StoreError::corrupt())?;
        self.connection.execute("UPDATE messages SET body=json_set(body,'$.file',json(?1)) WHERE owner=?2 AND conversation=?3 AND id=?4 AND json_extract(body,'$.kind')='file'", params![file, owner, peer, id]).map(|count| count == 1).map_err(StoreError::database)
    }

    pub fn store_file_deletion(
        &self,
        owner: &str,
        peer: &str,
        id: &str,
        incoming: bool,
        now: i64,
    ) -> Result<(), StoreError> {
        self.connection.execute("INSERT INTO file_deletions(owner,peer,id,incoming,created,epoch) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(owner,peer,id,incoming) DO UPDATE SET created=excluded.created,epoch=excluded.epoch", params![owner, peer, id, incoming, now, self.epoch]).map_err(StoreError::database)?;
        Ok(())
    }

    pub fn set_file_if(
        &self,
        owner: &str,
        peer: &str,
        id: &str,
        expected: &serde_json::Value,
        file: &serde_json::Value,
        _now: i64,
    ) -> Result<bool, StoreError> {
        let expected = serde_json::to_string(expected).map_err(|_| StoreError::corrupt())?;
        let file = serde_json::to_string(file).map_err(|_| StoreError::corrupt())?;
        self.connection.execute("UPDATE messages SET body=json_set(body,'$.file',json(?1)) WHERE owner=?2 AND conversation=?3 AND id=?4 AND json_extract(body,'$.kind')='file' AND json_extract(body,'$.file')=json(?5)", params![file, owner, peer, id, expected]).map(|count| count == 1).map_err(StoreError::database)
    }

    pub fn set_delivery(
        &self,
        owner: &str,
        peer: &str,
        id: &str,
        delivery: &str,
        _now: i64,
    ) -> Result<bool, StoreError> {
        if !["pending", "sent", "delivered", "read", "failed"].contains(&delivery) {
            return Err(StoreError::corrupt());
        }
        self.connection.execute("UPDATE messages SET body=json_set(body,'$.delivery',?1) WHERE owner=?2 AND conversation=?3 AND id=?4 AND json_extract(body,'$.delivery')!='read'", params![delivery, owner, peer, id]).map(|count| count == 1).map_err(StoreError::database)
    }

    pub fn set_saved_path(
        &self,
        owner: &str,
        peer: &str,
        id: &str,
        stored: &str,
        path: &Path,
        _now: i64,
    ) -> Result<bool, StoreError> {
        self.connection.execute("UPDATE messages SET body=json_set(body,'$.file.savedPath',?1) WHERE owner=?2 AND conversation=?3 AND id=?4 AND json_extract(body,'$.kind')='file' AND json_extract(body,'$.file.storedName')=?5 AND json_extract(body,'$.file.transferState')='available' AND json_extract(body,'$.file.sourceAvailable')=1", params![path.to_string_lossy(), owner, peer, id, stored]).map(|count| count == 1).map_err(StoreError::database)
    }

    pub fn recover_transfers(&self, owner: &str) -> Result<(), StoreError> {
        self.connection.execute("UPDATE messages SET body=json_set(body,'$.file.transferState','failed','$.file.progress',0) WHERE owner=?1 AND json_extract(body,'$.file.transferState')='transferring'", params![owner]).map_err(StoreError::database)?;
        Ok(())
    }

    pub fn mark_peer_files_unavailable(
        &self,
        owner: &str,
        peer: &str,
        _now: i64,
    ) -> Result<usize, StoreError> {
        self.connection
            .execute(
                "UPDATE messages SET body=json_set(body,'$.file.transferState','sender-offline','$.file.progress',0) WHERE owner=?1 AND conversation=?2 AND json_extract(body,'$.senderId')=?2 AND json_extract(body,'$.kind')='file' AND json_extract(body,'$.file.storedName') IS NULL AND json_extract(body,'$.file.savedPath') IS NULL AND json_extract(body,'$.file.transferState') IN ('missing','available','failed','transferring')",
                params![owner, peer],
            )
            .map_err(StoreError::database)
    }

    pub fn restore_peer_files_available(
        &self,
        owner: &str,
        peer: &str,
    ) -> Result<usize, StoreError> {
        self.connection
            .execute(
                "UPDATE messages SET body=json_set(body,'$.file.transferState','missing','$.file.progress',0) WHERE owner=?1 AND conversation=?2 AND json_extract(body,'$.senderId')=?2 AND json_extract(body,'$.kind')='file' AND json_extract(body,'$.file.storedName') IS NULL AND json_extract(body,'$.file.savedPath') IS NULL AND json_extract(body,'$.file.transferState')='sender-offline'",
                params![owner, peer],
            )
            .map_err(StoreError::database)
    }

    pub fn file_deletions(
        &self,
        owner: &str,
        peer: &str,
        incoming: bool,
        _now: i64,
    ) -> Result<Vec<String>, StoreError> {
        let mut query = self.connection.prepare("SELECT id FROM file_deletions WHERE owner=?1 AND peer=?2 AND incoming=?3").map_err(StoreError::database)?;
        let rows = query
            .query_map(params![owner, peer, incoming], |row| row.get(0))
            .map_err(StoreError::database)?;
        rows.map(|row| row.map_err(StoreError::database)).collect()
    }

    pub fn delete_from_conversation(
        &self,
        owner: &str,
        peer: &str,
        id: &str,
    ) -> Result<(), StoreError> {
        self.connection
            .execute(
                "DELETE FROM messages WHERE owner=?1 AND conversation=?2 AND id=?3",
                params![owner, peer, id],
            )
            .map_err(StoreError::database)?;
        Ok(())
    }

    pub fn accept_peer_key(
        &self,
        owner: &str,
        peer: &str,
        fingerprint: &str,
    ) -> Result<bool, StoreError> {
        let fingerprint = normalize_trusted_fingerprint(fingerprint);
        let connection = self.trusted.as_ref().unwrap_or(&self.connection);
        connection.execute_batch("CREATE TABLE IF NOT EXISTS trusted_keys(owner TEXT NOT NULL,peer TEXT NOT NULL,fingerprint TEXT NOT NULL,PRIMARY KEY(owner,peer))").map_err(StoreError::database)?;
        connection
            .execute(
                "INSERT OR IGNORE INTO trusted_keys(owner,peer,fingerprint) VALUES(?1,?2,?3)",
                params![owner, peer, fingerprint],
            )
            .map_err(StoreError::database)?;
        let stored: String = connection
            .query_row(
                "SELECT fingerprint FROM trusted_keys WHERE owner=?1 AND peer=?2",
                params![owner, peer],
                |row| row.get(0),
            )
            .map_err(StoreError::database)?;
        if stored.starts_with('{') {
            let normalized = normalize_trusted_fingerprint(&stored);
            self.replace_peer_key(owner, peer, &normalized)?;
            return Ok(normalized == fingerprint);
        }
        Ok(stored == fingerprint)
    }

    pub fn store_deletion(
        &self,
        owner: &str,
        peer: &str,
        id: &str,
        incoming: bool,
    ) -> Result<(), StoreError> {
        self.connection.execute_batch("CREATE TABLE IF NOT EXISTS deleted_messages(owner TEXT NOT NULL,peer TEXT NOT NULL,id TEXT NOT NULL,incoming INTEGER NOT NULL,epoch TEXT NOT NULL DEFAULT '',PRIMARY KEY(owner,peer,id,incoming))").map_err(StoreError::database)?;
        self.connection.execute("INSERT INTO deleted_messages(owner,peer,id,incoming,epoch) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(owner,peer,id,incoming) DO UPDATE SET epoch=excluded.epoch", params![owner,peer,id,incoming,self.epoch]).map_err(StoreError::database)?;
        Ok(())
    }

    pub fn deletions(
        &self,
        owner: &str,
        peer: &str,
        incoming: bool,
    ) -> Result<Vec<String>, StoreError> {
        self.connection.execute_batch("CREATE TABLE IF NOT EXISTS deleted_messages(owner TEXT NOT NULL,peer TEXT NOT NULL,id TEXT NOT NULL,incoming INTEGER NOT NULL,epoch TEXT NOT NULL DEFAULT '',PRIMARY KEY(owner,peer,id,incoming))").map_err(StoreError::database)?;
        let mut query = self
            .connection
            .prepare("SELECT id FROM deleted_messages WHERE owner=?1 AND peer=?2 AND incoming=?3 ORDER BY id")
            .map_err(StoreError::database)?;
        let rows = query
            .query_map(params![owner, peer, incoming], |row| {
                row.get::<_, String>(0)
            })
            .map_err(StoreError::database)?;
        rows.map(|row| row.map_err(StoreError::database)).collect()
    }

    pub fn prune(&mut self, _owner: &str, _now: i64, _files: &Path) -> Result<usize, StoreError> {
        Ok(0)
    }
}

pub fn valid_stored_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let device = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || (1..=9).any(|index| stem == format!("COM{index}") || stem == format!("LPT{index}"));
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && !name.ends_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        && !device
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_isolation_ordering_and_persistence_match_the_existing_store() {
        let temporary = tempfile::tempdir().unwrap();
        let mut store = ChatStore::open(&temporary.path().join("chat.sqlite3")).unwrap();
        let now = EPOCH_TEST_MS * 3;
        let mut message = ChatMessage {
            id: "shared-id".into(),
            owner_id: "alice".into(),
            conversation_id: "bob".into(),
            sender_id: "alice".into(),
            target_id: "bob".into(),
            kind: "text".into(),
            text: "hello".into(),
            created_at: now,
            sequence: 1,
            delivery: "pending".into(),
            file: None,
        };
        assert!(store.save(&message, now).unwrap());
        message.owner_id = "other".into();
        assert!(store.save(&message, now).unwrap());
        store.delete("alice", "shared-id").unwrap();
        assert!(store.conversation("alice", "bob", now).unwrap().is_empty());
        assert_eq!(store.conversation("other", "bob", now).unwrap().len(), 1);
        assert_eq!(
            store
                .prune("other", now + EPOCH_TEST_MS, temporary.path())
                .unwrap(),
            0
        );
        assert_eq!(
            store
                .conversation("other", "bob", now + EPOCH_TEST_MS)
                .unwrap()
                .len(),
            1
        );
        assert!(store.save(&message, now + EPOCH_TEST_MS).unwrap());
        for name in [
            "../session.enc",
            "..\\session.enc",
            "C:secret",
            "CON",
            "file:stream",
        ] {
            assert!(!valid_stored_name(name));
        }
    }

    #[test]
    fn delivery_updates_preserve_registered_file_and_read_state_with_owner_peer_and_persistence(
    ) {
        let root = tempfile::tempdir().unwrap();
        let store = ChatStore::open(&root.path().join("chat.sqlite")).unwrap();
        let now = EPOCH_TEST_MS * 3;
        let registered = serde_json::json!({"transferState":"transferring","progress":0});
        let message = ChatMessage {
            id: "message".into(),
            owner_id: "owner".into(),
            conversation_id: "peer".into(),
            sender_id: "peer".into(),
            target_id: "owner".into(),
            kind: "file".into(),
            text: String::new(),
            created_at: now,
            sequence: 1,
            delivery: "delivered".into(),
            file: Some(registered.clone()),
        };
        assert!(store.save(&message, now).unwrap());
        assert!(!store
            .set_delivery("other", "peer", "message", "read", now)
            .unwrap());
        assert!(!store
            .set_delivery("owner", "other", "message", "read", now)
            .unwrap());
        assert!(store
            .set_delivery("owner", "peer", "message", "read", now + EPOCH_TEST_MS)
            .unwrap());
        assert!(store
            .set_delivery("owner", "peer", "message", "invalid", now)
            .is_err());
        assert!(!store
            .set_delivery("owner", "peer", "message", "delivered", now)
            .unwrap());
        let read = store
            .message("owner", "peer", "message", now)
            .unwrap()
            .unwrap();
        assert_eq!(read.file.as_ref().unwrap(), &registered);
        assert_eq!(read.delivery, "read");
        let completed = serde_json::json!({"transferState":"available","progress":1});
        assert!(store
            .set_file_if("owner", "peer", "message", &registered, &completed, now)
            .unwrap());
        let saved = store
            .message("owner", "peer", "message", now)
            .unwrap()
            .unwrap();
        assert_eq!(saved.file.unwrap(), completed);
        assert_eq!(saved.delivery, "read");
    }

    #[test]
    fn epoch_helpers_validate_forward_month_format_and_boundaries() {
        assert!(valid_epoch_name("2026-12"));
        assert!(!valid_epoch_name("2026-13"));
        assert!(!valid_epoch_name("2026-00"));
        assert!(!valid_epoch_name("26-12"));
        assert!(epoch_from_file_name(Path::new("chat-2026-12.sqlite3")).as_deref() == Some("2026-12"));
        assert!(epoch_from_file_name(Path::new("chat.sqlite3")).is_none());
        let (start, end) = epoch_bounds_ms("2026-12").unwrap();
        assert_eq!(start, 1_796_083_200_000);
        assert_eq!(end, 1_798_761_600_000);
        assert!(start < EPOCH_TEST_MS && EPOCH_TEST_MS < end);
        assert!(!valid_stored_name("../chat-2026-12.sqlite3"));
    }

    #[test]
    fn save_preserves_read_state_and_saved_path_and_tombstones_are_indexed() {
        let temporary = tempfile::tempdir().unwrap();
        let store = ChatStore::open_with_epoch(&temporary.path().join("chat-2026-12.sqlite3"), "2026-12").unwrap();
        assert_eq!(store.epoch(), "2026-12");
        let now = EPOCH_TEST_MS;
        let mut message = ChatMessage {
            id: "offline-id".into(),
            owner_id: "owner".into(),
            conversation_id: "peer".into(),
            sender_id: "peer".into(),
            target_id: "owner".into(),
            kind: "file".into(),
            text: String::new(),
            created_at: now,
            sequence: 4,
            delivery: "delivered".into(),
            file: Some(serde_json::json!({"name":"a.bin","size":1,"sha256":"a".repeat(64),"storedName":null,"savedPath":"C:/saved/a.bin","sourceAvailable":false,"transferState":"available","progress":1})),
        };
        store.save(&message, now).unwrap();
        store.set_delivery("owner", "peer", &message.id, "read", now).unwrap();
        message.delivery = "delivered".into();
        message.text = "changed".into();
        store.save(&message, now).unwrap();
        let reloaded = store.message("owner", "peer", "offline-id", now).unwrap().unwrap();
        assert_eq!(reloaded.delivery, "read");
        assert_eq!(reloaded.file.as_ref().unwrap()["savedPath"], serde_json::json!("C:/saved/a.bin"));
        store.store_deletion("owner", "peer", "gone", true).unwrap();
        assert!(store.has_deletion("owner", "peer", "gone", true).unwrap());
        assert!(!store.has_deletion("owner", "peer", "other", true).unwrap());
        store.set_cleared_through_seq("owner", "peer", 9).unwrap();
        assert_eq!(store.cleared_through_seq("owner", "peer").unwrap(), 9);
        store.set_cleared_through_seq("owner", "peer", 3).unwrap();
        assert_eq!(store.cleared_through_seq("owner", "peer").unwrap(), 9);
    }

    #[test]
    fn trusted_keys_survive_separate_trusted_database() {
        let temporary = tempfile::tempdir().unwrap();
        let chat_path = temporary.path().join("chat-2026-12.sqlite3");
        let trusted_path = temporary.path().join("trusted-keys.sqlite3");
        let store = ChatStore::open_with_trusted(&chat_path, &trusted_path, "2026-12").unwrap();
        assert!(store.accept_peer_key("owner", "peer", "fingerprint-a").unwrap());
        assert!(!store.accept_peer_key("owner", "peer", "fingerprint-b").unwrap());
        assert_eq!(store.trusted_fingerprint("owner", "peer").unwrap().as_deref(), Some("fingerprint-a"));
        drop(store);
        let reopened = ChatStore::open_with_trusted(&temporary.path().join("chat-2027-01.sqlite3"), &trusted_path, "2027-01").unwrap();
        assert_eq!(reopened.chat_meta("chat_epoch").unwrap().as_deref(), Some("2027-01"));
        assert_eq!(reopened.trusted_fingerprint("owner", "peer").unwrap().as_deref(), Some("fingerprint-a"));
        reopened.replace_peer_key("owner", "peer", "fingerprint-c").unwrap();
        assert_eq!(reopened.trusted_fingerprint("owner", "peer").unwrap().as_deref(), Some("fingerprint-c"));
    }

    #[test]
    fn trusted_public_key_is_pinned_and_only_replaced_explicitly() {
        let temporary = tempfile::tempdir().unwrap();
        let chat_path = temporary.path().join("chat-2026-12.sqlite3");
        let trusted_path = temporary.path().join("trusted-keys.sqlite3");
        let store = ChatStore::open_with_trusted(&chat_path, &trusted_path, "2026-12").unwrap();
        assert!(store.accept_peer_bundle("owner", "peer", "fingerprint-a", "jwk-a").unwrap());
        assert!(store.trusted_fingerprint("owner", "peer").unwrap().as_deref() == Some("fingerprint-a"));
        assert!(store.trusted_public_key("owner", "peer").unwrap().as_deref() == Some("jwk-a"));
        assert!(!store.accept_peer_bundle("owner", "peer", "fingerprint-b", "jwk-b").unwrap());
        assert!(store.trusted_public_key("owner", "peer").unwrap().as_deref() == Some("jwk-a"));
        store.replace_peer_bundle("owner", "peer", "fingerprint-b", "jwk-b").unwrap();
        assert!(store.trusted_fingerprint("owner", "peer").unwrap().as_deref() == Some("fingerprint-b"));
        assert!(store.trusted_public_key("owner", "peer").unwrap().as_deref() == Some("jwk-b"));
    }

    #[test]
    fn legacy_json_trusted_fingerprint_is_normalized_to_sha256_hex() {
        let temporary = tempfile::tempdir().unwrap();
        let trusted_path = temporary.path().join("trusted-keys.sqlite3");
        let identity = crate::chat_crypto::ChatIdentity::generate();
        let public = identity.public_key().unwrap();
        let canonical = crate::chat_crypto::canonical_public_jwk(&public).unwrap();
        let value: serde_json::Value = serde_json::from_str(&canonical).unwrap();
        let raw = format!(
            "{{ \"key_ops\":[\"verify\"], \"ext\":true, \"x\":\"{}\", \"y\":\"{}\", \"crv\":\"P-256\", \"kty\":\"EC\" }}",
            value["x"].as_str().unwrap(),
            value["y"].as_str().unwrap()
        );
        let connection = Connection::open(&trusted_path).unwrap();
        connection
            .execute_batch("CREATE TABLE trusted_keys(owner TEXT NOT NULL,peer TEXT NOT NULL,fingerprint TEXT NOT NULL,PRIMARY KEY(owner,peer))")
            .unwrap();
        connection
            .execute("INSERT INTO trusted_keys(owner,peer,fingerprint) VALUES('owner','peer',?1)", params![raw])
            .unwrap();
        drop(connection);
        let store = ChatStore::open_with_trusted(&temporary.path().join("chat-2026-12.sqlite3"), &trusted_path, "2026-12").unwrap();
        let normalized = store.trusted_fingerprint("owner", "peer").unwrap().unwrap();
        assert_eq!(normalized.len(), 64);
        assert!(normalized.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert!(!normalized.starts_with('{'));
        assert_eq!(normalized, normalize_trusted_fingerprint(&raw));
        assert_eq!(normalized, normalize_trusted_fingerprint(canonical.as_str()));
        assert_eq!(normalized, crate::chat_crypto::fingerprint_hex(&raw).unwrap().0);
        assert_eq!(store.trusted_fingerprint("owner", "peer").unwrap().as_deref(), Some(normalized.as_str()));
    }

    #[test]
    fn repeated_file_meta_keeps_cached_file_state() {
        let temporary = tempfile::tempdir().unwrap();
        let store = ChatStore::open(&temporary.path().join("chat.sqlite3")).unwrap();
        let now = EPOCH_TEST_MS;
        let cached = ChatMessage {
            id: "file-id".into(),
            owner_id: "owner".into(),
            conversation_id: "peer".into(),
            sender_id: "peer".into(),
            target_id: "owner".into(),
            kind: "file".into(),
            text: String::new(),
            created_at: now,
            sequence: 1,
            delivery: "delivered".into(),
            file: Some(serde_json::json!({"name":"a.bin","size":4,"sha256":"a".repeat(64),"storedName":"native-cache:file-id","savedPath":null,"sourceAvailable":true,"transferState":"available","progress":1})),
        };
        store.save(&cached, now).unwrap();
        let mut repeated = cached.clone();
        repeated.file = Some(serde_json::json!({"name":"a.bin","size":4,"sha256":"a".repeat(64),"storedName":null,"savedPath":null,"sourceAvailable":false,"transferState":"missing","progress":0}));
        store.save(&repeated, now).unwrap();
        let reloaded = store.message("owner", "peer", "file-id", now).unwrap().unwrap();
        let file = reloaded.file.unwrap();
        assert_eq!(file["storedName"], serde_json::json!("native-cache:file-id"));
        assert_eq!(file["sourceAvailable"], serde_json::json!(true));
        assert_eq!(file["transferState"], serde_json::json!("available"));
        assert_eq!(file["progress"], serde_json::json!(1));
    }

    #[test]
    fn sender_offline_mark_keeps_user_saved_files() {
        let temporary = tempfile::tempdir().unwrap();
        let store = ChatStore::open(&temporary.path().join("chat.sqlite3")).unwrap();
        let now = EPOCH_TEST_MS;
        for (id, saved_path) in [("saved", "C:/saved/a.bin"), ("unsaved", "")] {
            let message = ChatMessage {
                id: id.into(),
                owner_id: "owner".into(),
                conversation_id: "peer".into(),
                sender_id: "peer".into(),
                target_id: "owner".into(),
                kind: "file".into(),
                text: String::new(),
                created_at: now,
                sequence: 1,
                delivery: "delivered".into(),
                file: Some(serde_json::json!({"name":"a.bin","size":4,"sha256":"a".repeat(64),"storedName":null,"savedPath":if saved_path.is_empty() { serde_json::Value::Null } else { serde_json::json!(saved_path) },"sourceAvailable":false,"transferState":"missing","progress":0})),
            };
            store.save(&message, now).unwrap();
        }
        assert_eq!(store.mark_peer_files_unavailable("owner", "peer", now).unwrap(), 1);
        let saved = store.message("owner", "peer", "saved", now).unwrap().unwrap();
        assert_eq!(saved.file.unwrap()["transferState"], "missing");
        let unsaved = store.message("owner", "peer", "unsaved", now).unwrap().unwrap();
        assert_eq!(unsaved.file.unwrap()["transferState"], "sender-offline");
    }

    #[test]
    fn restore_peer_files_available_restores_only_sender_offline_files() {
        let temporary = tempfile::tempdir().unwrap();
        let store = ChatStore::open(&temporary.path().join("chat.sqlite3")).unwrap();
        let now = EPOCH_TEST_MS;
        let base = |id: &str, state: &str, stored: serde_json::Value, saved: serde_json::Value| ChatMessage {
            id: id.into(),
            owner_id: "owner".into(),
            conversation_id: "peer".into(),
            sender_id: "peer".into(),
            target_id: "owner".into(),
            kind: "file".into(),
            text: String::new(),
            created_at: now,
            sequence: 1,
            delivery: "delivered".into(),
            file: Some(serde_json::json!({"name":"a.bin","size":4,"sha256":"a".repeat(64),"storedName":stored,"savedPath":saved,"sourceAvailable":false,"transferState":state,"progress":0})),
        };
        store.save(&base("offline", "missing", serde_json::Value::Null, serde_json::Value::Null), now).unwrap();
        store.save(&base("deleted", "deleted", serde_json::Value::Null, serde_json::Value::Null), now).unwrap();
        store.save(&base("cached", "available", serde_json::json!("abc.bin"), serde_json::Value::Null), now).unwrap();
        store.save(&base("saved", "missing", serde_json::Value::Null, serde_json::json!("C:/saved/a.bin")), now).unwrap();
        assert_eq!(store.mark_peer_files_unavailable("owner", "peer", now).unwrap(), 1);
        assert_eq!(store.message("owner", "peer", "offline", now).unwrap().unwrap().file.unwrap()["transferState"], "sender-offline");
        assert_eq!(store.restore_peer_files_available("owner", "peer").unwrap(), 1);
        assert_eq!(store.message("owner", "peer", "offline", now).unwrap().unwrap().file.unwrap()["transferState"], "missing");
        assert_eq!(store.message("owner", "peer", "deleted", now).unwrap().unwrap().file.unwrap()["transferState"], "deleted");
        assert_eq!(store.message("owner", "peer", "cached", now).unwrap().unwrap().file.unwrap()["transferState"], "available");
        assert_eq!(store.message("owner", "peer", "saved", now).unwrap().unwrap().file.unwrap()["transferState"], "missing");
    }
}
