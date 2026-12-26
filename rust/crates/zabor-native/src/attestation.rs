use base64::Engine;
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::time::{SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

pub struct Attestation {
    key: Zeroizing<String>,
    channel: &'static str,
    version: String,
}

#[cfg(any(windows, test))]
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LocalAdmission {
    schema_version: u32,
    channel: String,
    secret: Zeroizing<String>,
}

impl Attestation {
    #[cfg(any(windows, test))]
    fn from_local_bytes(bytes: &[u8], version: &str) -> Result<Self, &'static str> {
        let admission: LocalAdmission = serde_json::from_slice(bytes).map_err(|_| "private-client-admission-invalid")?;
        Self::from_admission(admission, version)
    }

    #[cfg(any(windows, test))]
    fn from_admission(admission: LocalAdmission, version: &str) -> Result<Self, &'static str> {
        if admission.schema_version != 1 || crate::private_update::private_version(version).is_none()
            || admission.secret.is_empty() || admission.secret.len() > 8192
            || admission.secret.chars().any(char::is_control) { return Err("private-client-admission-invalid"); }
        let channel = match admission.channel.as_str() {
            "dev" => "dev",
            "official" => "official",
            _ => return Err("private-client-admission-invalid"),
        };
        Ok(Self { key: admission.secret, channel, version: version.into() })
    }

    #[cfg(any(windows, test))]
    pub fn from_activation(channel: String, secret: Zeroizing<String>, version: &str) -> Result<Self, &'static str> {
        Self::from_admission(LocalAdmission { schema_version: 1, channel, secret }, version)
    }

    #[cfg(windows)]
    pub fn store_private_local(&self) -> Result<(), &'static str> {
        let local = std::env::var_os("LOCALAPPDATA").ok_or("private-client-admission-unavailable")?;
        let root = std::path::PathBuf::from(local).join("ZABOR/HybridPrivateSigning");
        self.store_private_directory(&root)
    }

    #[cfg(windows)]
    fn store_private_directory(&self, root: &std::path::Path) -> Result<(), &'static str> {
        use std::io::Write;
        use zabor_desktop_platform::{install_snapshot, install_transaction};
        let mut missing = Vec::new();
        let mut ancestor = root;
        loop {
            match std::fs::symlink_metadata(ancestor) {
                Ok(_) => break,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    missing.push(ancestor.to_path_buf());
                    ancestor = ancestor.parent().ok_or("private-client-admission-unavailable")?;
                }
                Err(_) => return Err("private-client-admission-unavailable"),
            }
        }
        let mut pins = install_snapshot::pin_namespace(ancestor).map_err(|_| "private-client-admission-unavailable")?;
        for directory in missing.into_iter().rev() {
            install_snapshot::create_owned_directory(&directory).map_err(|_| "private-client-admission-unavailable")?;
            pins.extend(install_snapshot::pin_owned_directory(&directory).map_err(|_| "private-client-admission-unavailable")?);
        }
        pins.extend(install_snapshot::pin_owned_directory(root).map_err(|_| "private-client-admission-unavailable")?);
        let path = root.join("client-admission.dpapi");
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {
                let existing = Self::from_private_file(&path, &self.version)?;
                if existing.key != self.key || existing.channel != self.channel { return Err("private-client-admission-conflict"); }
                return Ok(());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err("private-client-admission-unavailable"),
        }
        let plaintext = Zeroizing::new(serde_json::to_vec(&LocalAdmission {
            schema_version: 1, channel: self.channel.into(), secret: self.key.clone(),
        }).map_err(|_| "private-client-admission-invalid")?);
        let encrypted = windows_dpapi::encrypt_data(&plaintext, windows_dpapi::Scope::User, None)
            .map_err(|_| "private-client-admission-unavailable")?;
        let roundtrip = Zeroizing::new(windows_dpapi::decrypt_data(&encrypted, windows_dpapi::Scope::User, None)
            .map_err(|_| "private-client-admission-unavailable")?);
        if *roundtrip != *plaintext || encrypted.len() > 16384 { return Err("private-client-admission-invalid"); }
        let mut file = install_snapshot::create_owned_file(&path).map_err(|_| "private-client-admission-unavailable")?;
        let identity = zabor_desktop_platform::install_lease::file_identity(&file).map_err(|_| "private-client-admission-unavailable")?;
        let result = file.write_all(&encrypted).and_then(|_| file.sync_all());
        drop(file);
        if result.is_err() {
            let _ = install_transaction::delete_verified_file(&path, Some(identity));
            return Err("private-client-admission-unavailable");
        }
        let stored = Self::from_private_file(&path, &self.version)?;
        if stored.key != self.key || stored.channel != self.channel { return Err("private-client-admission-invalid"); }
        Ok(())
    }

    #[cfg(windows)]
    pub fn from_private_local(version: &str) -> Result<Self, &'static str> {
        let local = std::env::var_os("LOCALAPPDATA").ok_or("private-client-admission-unavailable")?;
        let path = std::path::PathBuf::from(local).join("ZABOR/HybridPrivateSigning/client-admission.dpapi");
        Self::from_private_file(&path, version)
    }

    #[cfg(windows)]
    fn from_private_file(path: &std::path::Path, version: &str) -> Result<Self, &'static str> {
        use std::fs::OpenOptions;
        use std::io::Read;
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        if crate::private_update::private_version(version).is_none() { return Err("private-client-admission-invalid"); }
        if !path.is_absolute() || path.components().any(|component| match component {
            std::path::Component::ParentDir | std::path::Component::CurDir => true,
            std::path::Component::Prefix(prefix) => !matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)),
            _ => false,
        }) {
            return Err("private-client-admission-unavailable");
        }
        for ancestor in path.ancestors() {
            let metadata = std::fs::symlink_metadata(ancestor).map_err(|_| "private-client-admission-unavailable")?;
            if metadata.file_attributes() & 0x400 != 0 { return Err("private-client-admission-unavailable"); }
        }
        let ancestors: Vec<_> = path.ancestors().skip(1).collect();
        let mut directories = Vec::new();
        for ancestor in ancestors.into_iter().rev() {
            let directory = OpenOptions::new().read(true).share_mode(3).custom_flags(0x02200000)
                .open(ancestor).map_err(|_| "private-client-admission-unavailable")?;
            let metadata = directory.metadata().map_err(|_| "private-client-admission-unavailable")?;
            if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 { return Err("private-client-admission-unavailable"); }
            directories.push(directory);
        }
        let mut file = OpenOptions::new().read(true).share_mode(1).custom_flags(0x00200000)
            .open(path).map_err(|_| "private-client-admission-unavailable")?;
        let metadata = file.metadata().map_err(|_| "private-client-admission-unavailable")?;
        if metadata.len() == 0 || metadata.len() > 16384 || metadata.file_attributes() & 0x400 != 0
            || !zabor_desktop_platform::install_lease::single_link_file(&file) { return Err("private-client-admission-invalid"); }
        let mut encrypted = Vec::new();
        file.by_ref().take(16385).read_to_end(&mut encrypted).map_err(|_| "private-client-admission-unavailable")?;
        if encrypted.len() as u64 != metadata.len() { return Err("private-client-admission-invalid"); }
        let plaintext = Zeroizing::new(windows_dpapi::decrypt_data(&encrypted, windows_dpapi::Scope::User, None)
            .map_err(|_| "private-client-admission-invalid")?);
        if plaintext.len() > 16384 { return Err("private-client-admission-invalid"); }
        Self::from_local_bytes(&plaintext, version)
    }

    #[cfg(not(windows))]
    pub fn from_private_local(_version: &str) -> Result<Self, &'static str> {
        Err("private-client-admission-windows-required")
    }

    pub fn from_environment(version: &str) -> Result<Option<Self>, &'static str> {
        let key = std::env::var("ZABOR_CLIENT_SECRET")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| option_env!("ZABOR_CLIENT_SECRET").filter(|value| !value.trim().is_empty()).map(str::to_owned));
        let Some(key) = key else {
            return Ok(None);
        };
        let channel_value = std::env::var("ZABOR_CLIENT_CHANNEL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| option_env!("ZABOR_CLIENT_CHANNEL").filter(|value| !value.trim().is_empty()).map(str::to_owned));
        let channel = match channel_value.as_deref() {
            Some("official") => "official",
            Some("dev") | None => "dev",
            _ => return Err("Unsupported desktop attestation channel"),
        };
        if semver::Version::parse(version).is_err() {
            return Err("Invalid attestation version");
        }
        Ok(Some(Self {
            key: Zeroizing::new(key),
            channel,
            version: version.into(),
        }))
    }

    pub fn token(&self) -> Result<Zeroizing<String>, &'static str> {
        let mut nonce = [0_u8; 8];
        getrandom::fill(&mut nonce).map_err(|_| "Random source unavailable")?;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "Invalid system clock")?
            .as_secs();
        self.sign(timestamp, nonce)
    }

    fn sign(&self, timestamp: u64, nonce: [u8; 8]) -> Result<Zeroizing<String>, &'static str> {
        let nonce = nonce
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let payload = format!("v1:{}:{}:{timestamp}:{nonce}", self.channel, self.version);
        let mut hmac = Hmac::<Sha256>::new_from_slice(self.key.as_bytes())
            .map_err(|_| "Invalid signing configuration")?;
        hmac.update(payload.as_bytes());
        let signature =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hmac.finalize().into_bytes());
        Ok(Zeroizing::new(format!("{payload}:{signature}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn installer_activation_creates_restricted_dpapi_idempotently_without_overwriting_conflicts() {
        let temporary = tempfile::Builder::new().prefix("zabor-hybrid-activation-")
            .tempdir().unwrap();
        let root = temporary.path().join("ZABOR/HybridPrivateSigning");
        let signing = Attestation::from_activation("dev".into(), Zeroizing::new("synthetic-activation-only".into()), "3.7.2-private.1").unwrap();
        signing.store_private_directory(&root).unwrap();
        let path = root.join("client-admission.dpapi");
        let before = std::fs::read(&path).unwrap();
        assert!(!before.windows(b"synthetic-activation-only".len()).any(|value| value == b"synthetic-activation-only"));
        let file = std::fs::File::open(&path).unwrap();
        zabor_desktop_platform::install_snapshot::require_owned_file(&file).unwrap();
        drop(file);
        signing.store_private_directory(&root).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let other = Attestation::from_activation("official".into(), Zeroizing::new("synthetic-conflict-only".into()), "3.7.2-private.1").unwrap();
        assert!(other.store_private_directory(&root).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::hard_link(&path, root.join("alias")).unwrap();
        assert!(signing.store_private_directory(&root).is_err());
        std::fs::remove_file(root.join("alias")).unwrap();
        temporary.close().unwrap();
    }

    #[test]
    fn activation_input_uses_the_same_private_attestation_validation_without_environment_fallback() {
        for (channel, secret, version) in [
            ("other", "synthetic-only", "3.7.2-private.1"),
            ("dev", "", "3.7.2-private.1"),
            ("dev", "line\nsecond", "3.7.2-private.1"),
            ("dev", "synthetic-only", "3.7.2"),
        ] {
            assert!(Attestation::from_activation(channel.into(), Zeroizing::new(secret.into()), version).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn local_admission_decrypts_current_user_dpapi_and_refuses_corruption_hardlinks_and_missing_files() {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-client-admission-")
            .tempdir().unwrap();
        let file = root.path().join("admission.dpapi");
        assert!(Attestation::from_private_file(&file, "3.7.2-private.1").is_err());
        let raw = br#"{"schemaVersion":1,"channel":"dev","secret":"synthetic-private-authority"}"#;
        let encrypted = windows_dpapi::encrypt_data(raw, windows_dpapi::Scope::User, None).unwrap();
        std::fs::write(&file, &encrypted).unwrap();
        let signing = Attestation::from_private_file(&file, "3.7.2-private.1").unwrap();
        assert!(signing.token().unwrap().starts_with("v1:dev:3.7.2-private.1:"));
        std::fs::hard_link(&file, root.path().join("alias")).unwrap();
        assert!(Attestation::from_private_file(&file, "3.7.2-private.1").is_err());
        std::fs::remove_file(root.path().join("alias")).unwrap();
        std::fs::write(&file, b"corrupt").unwrap();
        assert!(Attestation::from_private_file(&file, "3.7.2-private.1").is_err());
        std::fs::write(&file, vec![0; 16385]).unwrap();
        assert!(Attestation::from_private_file(&file, "3.7.2-private.1").is_err());
        assert_eq!(std::fs::metadata(&file).unwrap().len(), 16385);
        root.close().unwrap();
    }

    #[test]
    fn protected_private_admission_uses_exact_private_version_and_rejects_unrelated_or_malformed_fields() {
        let raw = br#"{"schemaVersion":1,"channel":"dev","secret":"synthetic-private-authority"}"#;
        let signing = Attestation::from_local_bytes(raw, "3.7.2-private.1").unwrap();
        let token = signing.sign(1700000000, [0x12; 8]).unwrap();
        assert!(token.starts_with("v1:dev:3.7.2-private.1:"));
        for version in ["3.8.0-rust", "3.7.2", "3.7.2-private.0"] {
            assert!(Attestation::from_local_bytes(raw, version).is_err());
        }
        for raw in [br#"{}"#.as_slice(),
            br#"{"schemaVersion":1,"channel":"other","secret":"synthetic"}"#,
            br#"{"schemaVersion":2,"channel":"dev","secret":"synthetic"}"#,
            br#"{"schemaVersion":1,"channel":"dev","secret":""}"#,
            br#"{"schemaVersion":1,"channel":"dev","secret":"first\nsecond"}"#,
            br#"{"schemaVersion":1,"channel":"dev","secret":"synthetic","unrelated":true}"#] {
            assert!(Attestation::from_local_bytes(raw, "3.7.2-private.1").is_err());
        }
    }

    #[test]
    fn token_uses_the_existing_six_field_hmac_contract() {
        let signing = Attestation {
            key: Zeroizing::new("local-fixture-only".into()),
            channel: "dev",
            version: "3.8.0-rust".into(),
        };
        let token = signing.sign(1700000000, [0x12; 8]).unwrap();
        let fields: Vec<_> = token.split(':').collect();
        assert_eq!(
            &fields[..5],
            &["v1", "dev", "3.8.0-rust", "1700000000", "1212121212121212"]
        );
        let signature = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(fields[5])
            .unwrap();
        let mut verifier = Hmac::<Sha256>::new_from_slice(b"local-fixture-only").unwrap();
        verifier.update(fields[..5].join(":").as_bytes());
        verifier.verify_slice(&signature).unwrap();
        assert_ne!(*signing.token().unwrap(), *signing.token().unwrap());
    }

    #[test]
    fn official_channel_supports_release_version_4_0_0() {
        let signing = Attestation {
            key: Zeroizing::new("local-fixture-only".into()),
            channel: "official",
            version: "4.0.0".into(),
        };
        let token = signing.sign(1700000000, [0xab; 8]).unwrap();
        assert!(token.starts_with("v1:official:4.0.0:1700000000:abababababababab:"));
        assert!(semver::Version::parse("4.0.0").is_ok());
    }
}
