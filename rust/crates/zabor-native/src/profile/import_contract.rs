use crate::chat_store::ChatMessage;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use zeroize::Zeroizing;

pub(super) const VERSION: u32 = 1;
pub(super) const MAX_EXPORT: usize = 67108864;
pub(super) const MAX_SNAPSHOT: u64 = 2147483648;
pub(super) const MAX_MESSAGES: usize = 50000;
pub(super) const MAX_STORAGE_ENTRIES: usize = 50000;
pub(super) const MAX_PASSWORD_BYTES: usize = 65536;
pub(super) const MAX_IDENTITY_BYTES: usize = 16384;
pub(super) const SNAPSHOT_MARKER: &str = ".native-copy-snapshot";
pub(super) const SNAPSHOT_CONTENT: &str = "zabor-electron-copy-v1";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ElectronExport {
    pub(super) version: u32,
    pub(super) session: ElectronSession,
    pub(super) identity: Option<Zeroizing<String>>,
    pub(super) app_settings: Value,
    pub(super) local_storage: BTreeMap<String, String>,
    pub(super) messages: Vec<ChatMessage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ElectronSession {
    pub(super) user_id: String,
    pub(super) login: String,
    pub(super) password: Zeroizing<String>,
    pub(super) settings: Value,
}
