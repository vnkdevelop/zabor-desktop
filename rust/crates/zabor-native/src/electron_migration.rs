use crate::auth::Credentials;
use crate::chat_crypto::ChatIdentity;
use crate::flight_recorder::{global, DiagnosticEventKind};
use crate::profile::{valid_owner_id, Profile};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Map, Value};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use zeroize::Zeroizing;

const MARKER_FILE: &str = ".electron-migrated";
const MAX_LEGACY_BYTES: usize = 2 * 1024 * 1024;
const AUDIO_SETTING_KEYS: &[&str] = &[
    "inputVolume",
    "outputVolume",
    "noiseSuppression",
    "language",
    "micThresholdMode",
    "manualThresholdValue",
    "smartNoiseModel",
    "speechAnalyzer",
    "echoCancellation",
    "suppressionStrength",
    "ultraLowLatency",
];

fn read_legacy_file(path: &Path) -> Option<Vec<u8>> {
    if crate::profile::import::check_path(path, true).is_err() {
        return None;
    }
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_LEGACY_BYTES as u64 {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_LEGACY_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > MAX_LEGACY_BYTES {
        return None;
    }
    Some(bytes)
}

fn decrypt_v10(key: &[u8], payload: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    if key.len() != 32 || payload.len() < 3 + 12 + 16 {
        return None;
    }
    if !payload.starts_with(b"v10") && !payload.starts_with(b"v11") {
        return None;
    }
    let cipher = Aes256Gcm::new_from_slice(key).ok()?;
    let nonce = Nonce::from_slice(&payload[3..15]);
    cipher.decrypt(nonce, &payload[15..]).ok().map(Zeroizing::new)
}

#[cfg(windows)]
fn read_os_crypt_key(legacy_root: &Path) -> Option<Zeroizing<Vec<u8>>> {
    let raw = read_legacy_file(&legacy_root.join("Local State"))?;
    let state: Value = serde_json::from_slice(&raw).ok()?;
    let encoded = state.get("os_crypt")?.get("encrypted_key")?.as_str()?;
    let decoded = STANDARD.decode(encoded).ok()?;
    let dpapi_blob = decoded.strip_prefix(b"DPAPI")?;
    let key = windows_dpapi::decrypt_data(dpapi_blob, windows_dpapi::Scope::User, None).ok()?;
    if key.len() != 32 {
        return None;
    }
    Some(Zeroizing::new(key))
}

#[cfg(windows)]
fn decrypt_electron_secret(os_key: Option<&[u8]>, payload: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    if let Some(key) = os_key {
        if let Some(plain) = decrypt_v10(key, payload) {
            return Some(plain);
        }
    }
    windows_dpapi::decrypt_data(payload, windows_dpapi::Scope::User, None)
        .ok()
        .map(Zeroizing::new)
}

#[cfg(not(windows))]
fn read_os_crypt_key(_legacy_root: &Path) -> Option<Zeroizing<Vec<u8>>> {
    None
}

#[cfg(not(windows))]
fn decrypt_electron_secret(os_key: Option<&[u8]>, payload: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    os_key.and_then(|key| decrypt_v10(key, payload))
}

fn mark_migrated(profile: &Profile) {
    let _ = std::fs::write(profile.root().join(MARKER_FILE), b"v1");
}

fn insert_if_absent(target: &mut Map<String, Value>, key: &str, value: Value) {
    if !target.contains_key(key) {
        target.insert(key.to_owned(), value);
    }
}

fn migrate_with_key(legacy_root: &Path, profile: &Profile, os_key: Option<&[u8]>) -> bool {
    let marker = profile.root().join(MARKER_FILE);
    if marker.exists() {
        return false;
    }
    if profile.root().join("session.enc").exists() {
        mark_migrated(profile);
        return false;
    }
    if !legacy_root.is_dir() {
        return false;
    }
    if crate::profile::import::check_path(legacy_root, false).is_err() {
        mark_migrated(profile);
        return false;
    }

    let mut migrated_session = false;
    let mut migrated_settings = false;
    let mut migrated_identity = false;
    let mut owner_id: Option<String> = None;
    let mut session_settings: Option<Value> = None;

    let session_bytes = read_legacy_file(&legacy_root.join("session.enc"))
        .and_then(|bytes| decrypt_electron_secret(os_key, &bytes))
        .or_else(|| read_legacy_file(&legacy_root.join("session.json")).map(Zeroizing::new));

    if let Some(bytes) = session_bytes {
        if let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) {
            session_settings = parsed.get("settings").cloned();
            let uid = parsed.get("userId").and_then(Value::as_str);
            let login = parsed.get("login").and_then(Value::as_str);
            let password = parsed.get("password").and_then(Value::as_str);
            if let (Some(uid), Some(login), Some(password)) = (uid, login, password) {
                if valid_owner_id(uid) && !login.is_empty() && !password.is_empty() {
                    let creds = Credentials {
                        username: login.to_owned(),
                        password: Zeroizing::new(password.to_owned()),
                    };
                    if profile.save_session(uid, &creds).is_ok() {
                        migrated_session = true;
                        owner_id = Some(uid.to_owned());
                    }
                }
            }
        }
    }

    if let Ok(current_settings) = profile.read_settings() {
        let mut settings = match current_settings {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        let mut changed = false;

        if let Some(Value::Object(legacy_audio)) = session_settings.as_ref() {
            for &key in AUDIO_SETTING_KEYS {
                if let Some(value) = legacy_audio.get(key) {
                    if !value.is_null() && !settings.contains_key(key) {
                        settings.insert(key.to_owned(), value.clone());
                        changed = true;
                    }
                }
            }
        }

        let app_settings = read_legacy_file(&legacy_root.join("app-settings.json"))
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());

        let open_at_login = app_settings
            .as_ref()
            .and_then(|v| v.get("openAtLogin").and_then(Value::as_bool))
            .or_else(|| {
                session_settings
                    .as_ref()
                    .and_then(|v| v.get("openAtLogin").and_then(Value::as_bool))
            });
        let minimize_to_tray = app_settings
            .as_ref()
            .and_then(|v| v.get("minimizeToTray").and_then(Value::as_bool))
            .or_else(|| {
                session_settings
                    .as_ref()
                    .and_then(|v| v.get("minimizeToTray").and_then(Value::as_bool))
            });

        if open_at_login.is_some() || minimize_to_tray.is_some() {
            if !settings.contains_key("nativeDesktop") {
                settings.insert(
                    "nativeDesktop".to_owned(),
                    json!({
                        "openAtLogin": open_at_login.unwrap_or(false),
                        "minimizeToTray": minimize_to_tray.unwrap_or(true),
                    }),
                );
                changed = true;
            }
        }

        if let Some(policy_bytes) = read_legacy_file(&legacy_root.join("webrtc-ip-policy.json")) {
            if let Ok(policy) = serde_json::from_slice::<Value>(&policy_bytes) {
                if let Some(relay) = policy.get("relayOnly").and_then(Value::as_bool) {
                    insert_if_absent(&mut settings, "relayOnly", Value::Bool(relay));
                    changed = true;
                }
            }
        }

        if changed && profile.write_settings(&Value::Object(settings)).is_ok() {
            migrated_settings = true;
        }
    }

    if let Some(uid) = owner_id.as_deref() {
        if matches!(profile.load_owner_identity(uid), Ok(None)) {
            if let Some(bytes) = read_legacy_file(&legacy_root.join("chat-identity.enc"))
                .and_then(|bytes| decrypt_electron_secret(os_key, &bytes))
            {
                if let Ok(text) = std::str::from_utf8(&bytes) {
                    if let Ok(identity) = ChatIdentity::import(text) {
                        if let Ok(exported) = identity.export() {
                            if profile.save_owner_identity(uid, &exported).is_ok() {
                                migrated_identity = true;
                            }
                        }
                    }
                }
            }
        }
    }

    mark_migrated(profile);
    global().record(
        DiagnosticEventKind::AppLifecycle,
        "electron_migration",
        &format!(
            "session={migrated_session} settings={migrated_settings} identity={migrated_identity}"
        ),
    );
    true
}

pub fn migrate_from_electron_if_needed(roaming_appdata: &Path, profile: &Profile) -> bool {
    let legacy_root = roaming_appdata.join("zabor-desktop");
    if profile.root().join(MARKER_FILE).exists() {
        return false;
    }
    if profile.root().join("session.enc").exists() {
        mark_migrated(profile);
        return false;
    }
    if !legacy_root.is_dir() {
        return false;
    }
    let os_key = read_os_crypt_key(&legacy_root);
    migrate_with_key(&legacy_root, profile, os_key.as_deref().map(Vec::as_slice))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encrypt_v10(key: &[u8; 32], plaintext: &[u8]) -> Vec<u8> {
        let cipher = Aes256Gcm::new_from_slice(key).unwrap();
        let nonce_bytes = [7_u8; 12];
        let nonce = Nonce::from_slice(&nonce_bytes);
        let ciphertext = cipher.encrypt(nonce, plaintext).unwrap();
        let mut output = b"v10".to_vec();
        output.extend_from_slice(&nonce_bytes);
        output.extend_from_slice(&ciphertext);
        output
    }

    #[test]
    fn migrates_encrypted_electron_session_settings_and_identity_once() {
        let temp = tempfile::tempdir().unwrap();
        let legacy = temp.path().join("zabor-desktop");
        let native = temp.path().join("zabor-desktop-hybrid/native-profile");
        std::fs::create_dir_all(&legacy).unwrap();
        let key = [42_u8; 32];
        let identity = ChatIdentity::generate();
        let identity_json = identity.export().unwrap();
        let session_json = json!({
            "userId": "user-123",
            "login": "tester",
            "password": "synthetic-password",
            "settings": {
                "inputVolume": 120.0,
                "outputVolume": 80.0,
                "selectedInput": "mic-1",
                "selectedOutput": "spk-1",
                "noiseSuppression": true,
                "language": "ru",
                "openAtLogin": false,
                "minimizeToTray": true,
                "micThresholdMode": "manual",
                "manualThresholdValue": -30.0,
                "smartNoiseModel": "rnnoise",
                "speechAnalyzer": true,
                "echoCancellation": false,
                "suppressionStrength": 18.0,
                "ultraLowLatency": true
            }
        });
        std::fs::write(
            legacy.join("session.enc"),
            encrypt_v10(&key, serde_json::to_vec(&session_json).unwrap().as_slice()),
        )
        .unwrap();
        std::fs::write(
            legacy.join("chat-identity.enc"),
            encrypt_v10(&key, identity_json.as_bytes()),
        )
        .unwrap();
        std::fs::write(
            legacy.join("app-settings.json"),
            r#"{"openAtLogin":true,"minimizeToTray":false}"#,
        )
        .unwrap();
        std::fs::write(legacy.join("webrtc-ip-policy.json"), r#"{"relayOnly":true}"#).unwrap();

        let profile = Profile::open(&native).unwrap();
        assert!(migrate_with_key(&legacy, &profile, Some(&key)));
        assert!(native.join(MARKER_FILE).exists());

        #[cfg(windows)]
        {
            let loaded = profile.load_session().unwrap().unwrap();
            assert_eq!(loaded.user_id, "user-123");
            assert_eq!(loaded.username, "tester");
            assert_eq!(loaded.password.as_str(), "synthetic-password");
            let loaded_identity = profile.load_owner_identity("user-123").unwrap().unwrap();
            let parsed = ChatIdentity::import(std::str::from_utf8(&loaded_identity).unwrap()).unwrap();
            assert_eq!(parsed.public_key().unwrap(), identity.public_key().unwrap());
        }

        let settings = profile.read_settings().unwrap();
        assert_eq!(settings["inputVolume"], 120.0);
        assert!(settings.get("selectedInput").is_none());
        assert!(settings.get("selectedOutput").is_none());
        assert_eq!(settings["language"], "ru");
        assert_eq!(settings["relayOnly"], true);
        assert_eq!(settings["nativeDesktop"]["openAtLogin"], true);
        assert_eq!(settings["nativeDesktop"]["minimizeToTray"], false);
        assert_eq!(settings["ultraLowLatency"], true);

        assert!(!migrate_with_key(&legacy, &profile, Some(&key)));
        assert!(legacy.join("session.enc").exists());
    }

    #[test]
    fn skips_migration_when_native_session_already_exists_and_writes_marker() {
        let temp = tempfile::tempdir().unwrap();
        let legacy = temp.path().join("zabor-desktop");
        let native = temp.path().join("zabor-desktop-hybrid/native-profile");
        std::fs::create_dir_all(&legacy).unwrap();
        let key = [9_u8; 32];
        let legacy_session = json!({
            "userId": "old-user",
            "login": "old",
            "password": "old-password"
        });
        std::fs::write(
            legacy.join("session.enc"),
            encrypt_v10(&key, serde_json::to_vec(&legacy_session).unwrap().as_slice()),
        )
        .unwrap();
        let profile = Profile::open(&native).unwrap();
        #[cfg(windows)]
        {
            profile
                .save_session(
                    "new-user",
                    &Credentials {
                        username: "new".into(),
                        password: Zeroizing::new("new-password".into()),
                    },
                )
                .unwrap();
            assert!(!migrate_with_key(&legacy, &profile, Some(&key)));
            assert!(native.join(MARKER_FILE).exists());
            assert_eq!(profile.load_session().unwrap().unwrap().user_id, "new-user");
        }
    }

    #[test]
    fn malformed_legacy_files_do_not_fail_startup_and_marker_is_written() {
        let temp = tempfile::tempdir().unwrap();
        let legacy = temp.path().join("zabor-desktop");
        let native = temp.path().join("zabor-desktop-hybrid/native-profile");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("session.enc"), b"corrupt-data").unwrap();
        std::fs::write(legacy.join("chat-identity.enc"), b"v10short").unwrap();
        std::fs::write(legacy.join("app-settings.json"), b"{invalid").unwrap();
        std::fs::write(legacy.join("webrtc-ip-policy.json"), b"[]").unwrap();

        let profile = Profile::open(&native).unwrap();
        assert!(migrate_with_key(&legacy, &profile, Some(&[1_u8; 32])));
        assert!(native.join(MARKER_FILE).exists());
        assert!(!migrate_with_key(&legacy, &profile, Some(&[1_u8; 32])));
    }
}
