use p256::ecdsa::{signature::Verifier, Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub mod runtime;
pub mod evidence;
pub mod installation;
#[cfg(windows)]
pub mod snapshot;

pub const MANIFEST_SIGNATURE_DOMAIN: &[u8] = b"ZABOR-HYBRID-PRIVATE-UPDATE-V1\0";
pub const CHANNEL: &str = "hybrid-private-local";
pub const IDENTIFIER: &str = "com.zabor.hybrid-private";
pub const PROFILE_NAMESPACE: &str = "zabor-desktop-hybrid-private";
pub const EXECUTABLE: &str = "zabor-hybrid-private.exe";
pub const MAX_MANIFEST_BYTES: usize = 65_536;
pub const MAX_INSTALLER_BYTES: u64 = 1024 * 1024 * 1024;
pub const MAX_SEQUENCE: u64 = (1 << 53) - 1;
pub const MAX_LIFETIME_SECONDS: u64 = 7 * 24 * 60 * 60;

pub fn digest(bytes: &[u8]) -> String { format!("{:x}", Sha256::digest(bytes)) }

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Installer {
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub unsigned: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrivateUpdateManifest {
    pub manifest_version: u32,
    pub channel: String,
    pub identifier: String,
    pub profile_namespace: String,
    pub version: String,
    pub platform: String,
    pub architecture: String,
    pub fixture: bool,
    pub commit: String,
    pub sequence: u64,
    pub issued_at: u64,
    pub expires_at: u64,
    pub data_schema: u32,
    pub minimum_data_schema: u32,
    pub maximum_data_schema: u32,
    pub release_manifest_sha256: String,
    pub installation_acceptance_sha256: String,
    pub installer: Installer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("private-update-trust-pin-required")]
    TrustPin,
    #[error("private-update-manifest-length-invalid")]
    Length,
    #[error("private-update-manifest-signature-invalid")]
    Signature,
    #[error("private-update-manifest-json-invalid")]
    Json,
    #[error("private-update-manifest-policy-rejected")]
    Policy,
    #[error("private-update-manifest-expired-or-future")]
    Freshness,
    #[error("private-update-sequence-replayed")]
    Replay,
    #[error("private-update-installed-state-invalid")]
    InstalledState,
    #[error("private-update-upgrade-or-schema-policy-rejected")]
    Upgrade,
    #[error("private-update-transport-failed")]
    Transport,
    #[error("private-update-cancelled")]
    Cancelled,
    #[error("private-update-storage-failed")]
    Storage,
    #[error("private-update-payload-mismatch")]
    Payload,
    #[error("private-update-busy")]
    Busy,
}

pub struct TrustedManifestKey {
    key: VerifyingKey,
}

impl TrustedManifestKey {
    pub fn verify_installation(&self, raw: &[u8], signature: &[u8]) -> Result<(), Error> {
        if raw.is_empty() || raw.len() > 8 * 1024 * 1024 { return Err(Error::Length); }
        let signature = Signature::from_slice(signature).map_err(|_| Error::Signature)?;
        if signature.normalize_s().is_some() { return Err(Error::Signature); }
        let message = [b"ZABOR-HYBRID-PRIVATE-INSTALL-V1\0".as_slice(), raw].concat();
        self.key.verify(&message, &signature).map_err(|_| Error::Signature)
    }

    pub fn from_pinned_sec1(public_key: &[u8], pinned_sha256: &str) -> Result<Self, Error> {
        if public_key.len() != 65 || public_key.first() != Some(&4)
            || !hex_digest(pinned_sha256, 64)
            || format!("{:x}", Sha256::digest(public_key)) != pinned_sha256 {
            return Err(Error::TrustPin);
        }
        let key = VerifyingKey::from_sec1_bytes(public_key).map_err(|_| Error::TrustPin)?;
        Ok(Self { key })
    }
}

pub struct VerifiedPrivateRelease {
    manifest: PrivateUpdateManifest,
    manifest_sha256: String,
    raw: Vec<u8>,
    signature: Vec<u8>,
}

impl VerifiedPrivateRelease {
    pub fn verify(raw: &[u8], signature: &[u8], trust: &TrustedManifestKey, now: u64, highest_sequence: u64) -> Result<Self, Error> {
        if raw.is_empty() || raw.len() > MAX_MANIFEST_BYTES { return Err(Error::Length); }
        let signature = Signature::from_slice(signature).map_err(|_| Error::Signature)?;
        if signature.normalize_s().is_some() { return Err(Error::Signature); }
        let mut message = Vec::with_capacity(MANIFEST_SIGNATURE_DOMAIN.len() + raw.len());
        message.extend_from_slice(MANIFEST_SIGNATURE_DOMAIN);
        message.extend_from_slice(raw);
        trust.key.verify(&message, &signature).map_err(|_| Error::Signature)?;
        let manifest: PrivateUpdateManifest = serde_json::from_slice(raw).map_err(|_| Error::Json)?;
        validate_manifest(&manifest)?;
        if !fresh(&manifest, now) { return Err(Error::Freshness); }
        if highest_sequence > MAX_SEQUENCE || manifest.sequence <= highest_sequence { return Err(Error::Replay); }
        Ok(Self { manifest, manifest_sha256: format!("{:x}", Sha256::digest(raw)), raw: raw.to_vec(), signature: signature.to_bytes().to_vec() })
    }

    pub fn manifest(&self) -> &PrivateUpdateManifest { &self.manifest }
    pub fn manifest_sha256(&self) -> &str { &self.manifest_sha256 }

    pub fn prepare(self, installed: InstalledState, now: u64) -> Result<UpgradePlan, Error> {
        if !fresh(&self.manifest, now) { return Err(Error::Freshness); }
        if self.manifest.sequence <= installed.highest_sequence { return Err(Error::Replay); }
        if private_version(&self.manifest.version).ok_or(Error::Upgrade)? <= installed.version
            || self.manifest.data_schema != installed.data_schema
            || self.manifest.minimum_data_schema != installed.data_schema
            || self.manifest.maximum_data_schema != installed.data_schema {
            return Err(Error::Upgrade);
        }
        Ok(UpgradePlan { release: self, installed })
    }
}

pub struct InstalledState {
    version: [u16; 4],
    data_schema: u32,
    highest_sequence: u64,
}

impl InstalledState {
    pub fn new(version: &str, data_schema: u32, highest_sequence: u64) -> Result<Self, Error> {
        if !(1..=1000).contains(&data_schema) || highest_sequence > MAX_SEQUENCE { return Err(Error::InstalledState); }
        Ok(Self { version: private_version(version).ok_or(Error::InstalledState)?, data_schema, highest_sequence })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfilePreservation {
    pub identifier: &'static str,
    pub executable: &'static str,
    pub native_profile_relative: &'static str,
    pub webview_relative: &'static str,
    pub keep_app_data: bool,
    pub permit_schema_change: bool,
    pub permit_import: bool,
}

pub struct UpgradePlan {
    release: VerifiedPrivateRelease,
    installed: InstalledState,
}

impl UpgradePlan {
    pub fn into_release(self) -> VerifiedPrivateRelease { self.release }
    pub fn target(&self) -> &VerifiedPrivateRelease { &self.release }
    pub fn data_schema(&self) -> u32 { self.installed.data_schema }
    pub fn preservation(&self) -> ProfilePreservation {
        ProfilePreservation { identifier: IDENTIFIER, executable: EXECUTABLE,
            native_profile_relative: "zabor-desktop-hybrid-private/native-profile",
            webview_relative: "zabor-desktop-hybrid-private/webview", keep_app_data: true,
            permit_schema_change: false, permit_import: false }
    }
    pub fn matches_installer_bytes(&self, bytes: &[u8]) -> bool {
        bytes.len() as u64 == self.release.manifest.installer.size
            && format!("{:x}", Sha256::digest(bytes)) == self.release.manifest.installer.sha256
    }
}

pub(crate) fn fresh(manifest: &PrivateUpdateManifest, now: u64) -> bool { manifest.issued_at <= now && now < manifest.expires_at }

fn hex_digest(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        && value.bytes().any(|byte| byte != b'0')
}

pub(crate) fn private_version(value: &str) -> Option<[u16; 4]> {
    if value.len() > 31 { return None; }
    let (core, revision) = value.split_once("-private.")?;
    let components: Vec<_> = core.split('.').chain(std::iter::once(revision)).collect();
    if components.len() != 4 { return None; }
    let mut parsed = [0; 4];
    for (index, component) in components.iter().enumerate() {
        if component.is_empty() || !component.bytes().all(|byte| byte.is_ascii_digit())
            || (component.len() > 1 && component.starts_with('0')) { return None; }
        parsed[index] = component.parse().ok()?;
    }
    (parsed[3] != 0).then_some(parsed)
}

fn validate_manifest(manifest: &PrivateUpdateManifest) -> Result<(), Error> {
    if manifest.manifest_version != 1 || manifest.channel != CHANNEL || manifest.identifier != IDENTIFIER
        || manifest.profile_namespace != PROFILE_NAMESPACE || manifest.platform != "win32" || manifest.architecture != "x64"
        || manifest.fixture || private_version(&manifest.version).is_none() || !hex_digest(&manifest.commit, 40)
        || manifest.sequence == 0 || manifest.sequence > MAX_SEQUENCE || manifest.issued_at > MAX_SEQUENCE
        || manifest.expires_at > MAX_SEQUENCE || manifest.expires_at <= manifest.issued_at
        || manifest.expires_at - manifest.issued_at > MAX_LIFETIME_SECONDS
        || !(1..=1000).contains(&manifest.data_schema) || manifest.minimum_data_schema == 0
        || manifest.minimum_data_schema > manifest.data_schema || manifest.maximum_data_schema < manifest.data_schema
        || manifest.maximum_data_schema > 1000 || !hex_digest(&manifest.release_manifest_sha256, 64)
        || !hex_digest(&manifest.installation_acceptance_sha256, 64)
        || manifest.installer.name != format!("ZABOR-Hybrid-Private-{}-x64-unsigned.exe", manifest.version)
        || !manifest.installer.unsigned || manifest.installer.size == 0 || manifest.installer.size > MAX_INSTALLER_BYTES
        || !hex_digest(&manifest.installer.sha256, 64) {
        return Err(Error::Policy);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::{signature::Signer, SigningKey};
    use serde_json::json;

    fn key() -> SigningKey {
        loop {
            let mut bytes = [0; 32];
            getrandom::fill(&mut bytes).unwrap();
            if let Ok(key) = SigningKey::from_slice(&bytes) { return key; }
        }
    }

    fn trust(key: &SigningKey) -> TrustedManifestKey {
        let public = key.verifying_key().to_encoded_point(false);
        TrustedManifestKey::from_pinned_sec1(public.as_bytes(), &format!("{:x}", Sha256::digest(public.as_bytes()))).unwrap()
    }

    fn manifest() -> PrivateUpdateManifest {
        PrivateUpdateManifest { manifest_version: 1, channel: CHANNEL.into(), identifier: IDENTIFIER.into(),
            profile_namespace: PROFILE_NAMESPACE.into(), version: "3.7.2-private.2".into(), platform: "win32".into(),
            architecture: "x64".into(), fixture: false, commit: "1234567890abcdef1234567890abcdef12345678".into(),
            sequence: 2, issued_at: 100, expires_at: 200, data_schema: 1, minimum_data_schema: 1, maximum_data_schema: 1,
            release_manifest_sha256: format!("{:x}", Sha256::digest(b"private release fixture")),
            installation_acceptance_sha256: format!("{:x}", Sha256::digest(b"installation evidence fixture, not acceptance")),
            installer: Installer { name: "ZABOR-Hybrid-Private-3.7.2-private.2-x64-unsigned.exe".into(), size: 7,
                sha256: format!("{:x}", Sha256::digest(b"fixture")), unsigned: true } }
    }

    fn sign(key: &SigningKey, raw: &[u8], domain: &[u8]) -> Vec<u8> {
        let mut message = domain.to_vec(); message.extend_from_slice(raw);
        let signature: Signature = key.sign(&message);
        signature.normalize_s().unwrap_or(signature).to_bytes().to_vec()
    }

    fn verify(key: &SigningKey, manifest: &PrivateUpdateManifest) -> Result<VerifiedPrivateRelease, Error> {
        let raw = serde_json::to_vec(manifest).unwrap();
        VerifiedPrivateRelease::verify(&raw, &sign(key, &raw, MANIFEST_SIGNATURE_DOMAIN), &trust(key), 150, 1)
    }

    #[test]
    fn missing_wrong_or_noncanonical_public_key_pin_never_creates_trust() {
        let first = key(); let other = key(); let public = first.verifying_key().to_encoded_point(false);
        let pin = format!("{:x}", Sha256::digest(public.as_bytes()));
        for candidate in ["", &"0".repeat(64), &pin.to_uppercase(), &format!("{:x}", Sha256::digest(other.verifying_key().to_encoded_point(false).as_bytes()))] {
            assert!(TrustedManifestKey::from_pinned_sec1(public.as_bytes(), candidate).is_err());
        }
        assert!(TrustedManifestKey::from_pinned_sec1(&[], &pin).is_err());
        let compressed = first.verifying_key().to_encoded_point(true);
        assert!(TrustedManifestKey::from_pinned_sec1(compressed.as_bytes(), &format!("{:x}", Sha256::digest(compressed.as_bytes()))).is_err());
        let mut invalid = [0; 65]; invalid[0] = 4;
        assert!(TrustedManifestKey::from_pinned_sec1(&invalid, &format!("{:x}", Sha256::digest(invalid))).is_err());
    }

    #[test]
    fn exact_manifest_bytes_private_domain_and_key_are_required_even_for_unsigned_installer() {
        let key = key(); let raw = serde_json::to_vec(&manifest()).unwrap(); let trusted = trust(&key);
        let signature = sign(&key, &raw, MANIFEST_SIGNATURE_DOMAIN);
        let verified = VerifiedPrivateRelease::verify(&raw, &signature, &trusted, 150, 1).unwrap();
        assert_eq!(verified.manifest_sha256(), format!("{:x}", Sha256::digest(&raw)));
        assert_eq!(verified.raw, raw);
        assert_eq!(verified.signature, signature);
        assert!(verified.manifest().installer.unsigned);
        let mut altered = raw.clone(); altered.push(b' ');
        assert!(matches!(VerifiedPrivateRelease::verify(&altered, &signature, &trusted, 150, 1), Err(Error::Signature)));
        assert!(matches!(VerifiedPrivateRelease::verify(&raw, &signature, &trust(&self::key()), 150, 1), Err(Error::Signature)));
        for domain in [b"".as_slice(), crate::update::MANIFEST_SIGNATURE_DOMAIN] {
            assert!(matches!(VerifiedPrivateRelease::verify(&raw, &sign(&key, &raw, domain), &trusted, 150, 1), Err(Error::Signature)));
        }
        assert!(matches!(VerifiedPrivateRelease::verify(&raw, &[], &trusted, 150, 1), Err(Error::Signature)));
        let signature = Signature::from_slice(&signature).unwrap();
        let (r, s) = signature.split_scalars();
        let high = Signature::from_scalars(r.to_bytes(), (-*s).to_bytes()).unwrap();
        assert!(high.normalize_s().is_some());
        assert!(matches!(VerifiedPrivateRelease::verify(&raw, &high.to_bytes(), &trusted, 150, 1), Err(Error::Signature)));
    }

    #[test]
    fn private_signatures_cannot_supply_native_beta_verified_release_or_installation_gate() {
        let key = key(); let raw = serde_json::to_vec(&manifest()).unwrap();
        assert!(crate::update::VerifiedRelease::verify(&raw, &sign(&key, &raw, MANIFEST_SIGNATURE_DOMAIN),
            key.verifying_key().to_encoded_point(false).as_bytes(), 150, 1).is_err());
        assert!(crate::update::VerifiedRelease::verify(&raw, &sign(&key, &raw, crate::update::MANIFEST_SIGNATURE_DOMAIN),
            key.verifying_key().to_encoded_point(false).as_bytes(), 150, 1).is_err());
        assert!(!crate::release::ReleaseGate::default().installation_allowed());
    }

    #[test]
    fn installation_signature_requires_its_own_domain_exact_bytes_and_independent_pin() {
        let key = key();
        let trusted = trust(&key);
        let raw = b"ephemeral unit-test installation statement";
        let domain = b"ZABOR-HYBRID-PRIVATE-INSTALL-V1\0";
        let signature = sign(&key, raw, domain);
        assert!(trusted.verify_installation(raw, &signature).is_ok());
        assert!(trusted.verify_installation(raw, &sign(&key, raw, MANIFEST_SIGNATURE_DOMAIN)).is_err());
        assert!(VerifiedPrivateRelease::verify(raw, &signature, &trusted, 150, 0).is_err());
        assert!(trusted.verify_installation(b"altered", &signature).is_err());
        assert!(trust(&self::key()).verify_installation(raw, &signature).is_err());
        assert!(trusted.verify_installation(&[], &signature).is_err());
    }

    #[test]
    fn signed_evidence_requires_exact_bytes_private_release_build_payload_and_acceptance() {
        let key = key();
        let original = json!({"schemaVersion":1,"channel":CHANNEL,"identifier":IDENTIFIER,"version":"3.7.2-private.2","fixture":false,
            "source":{"commit":manifest().commit},"build":{"profile":"release","target":"x86_64-pc-windows-msvc",
                "configuration":"src-tauri/tauri.private.conf.json","locked":true,"offline":true,"defaultFeatures":false,
                "frontend":"dist/hybrid-private","features":["account-bridge","neural-dsp"]},
            "payload":[{"path":EXECUTABLE,"size":7,"sha256":digest(b"fixture")}],"evidence":{}});
        let verify_evidence = |value: serde_json::Value, bad_checks: bool| {
            let raw = serde_json::to_vec(&value).unwrap();
            let mut signed = manifest();
            signed.release_manifest_sha256 = digest(&raw);
            let acceptance = serde_json::to_vec(&json!({"schemaVersion":1,"kind":"hybrid-private-installation-acceptance","fixture":false,
                "releaseManifestSha256":signed.release_manifest_sha256,"installerSha256":signed.installer.sha256,
                "uninstallerSha256":"d".repeat(64),"checks":if bad_checks {vec!["install"]} else {vec!["install","reinstall","uninstall","stable-preservation","private-data-preservation"]}})).unwrap();
            signed.installation_acceptance_sha256 = digest(&acceptance);
            let release = verify(&key, &signed).unwrap();
            let result = evidence::VerifiedEvidence::verify(&release, &raw, &acceptance);
            assert!(evidence::VerifiedEvidence::verify(&release, &[raw.as_slice(), b" "].concat(), &acceptance).is_err());
            result
        };
        let evidence = verify_evidence(original.clone(), false).unwrap();
        assert_eq!(evidence.payload()[0].path, EXECUTABLE);
        assert_eq!(evidence.uninstaller_sha256(), "d".repeat(64));
        assert!(verify_evidence(original.clone(), true).is_err());
        for (field, value) in [("fixture", json!(true)), ("version", json!("3.7.2-private.1")), ("extra", json!(true))] {
            let mut invalid = original.clone(); invalid[field] = value;
            assert!(verify_evidence(invalid, false).is_err());
        }
        for (field, value) in [("profile", json!("debug")), ("features", json!(["account-bridge","receiver-probe"])),
            ("defaultFeatures", json!(true)), ("frontend", json!("dist/hybrid-prototype"))] {
            let mut invalid = original.clone(); invalid["build"][field] = value;
            assert!(verify_evidence(invalid, false).is_err());
        }
        let mut duplicate = original.clone(); duplicate["payload"].as_array_mut().unwrap().push(original["payload"][0].clone());
        assert!(verify_evidence(duplicate, false).is_err());
        for path in ["../foreign.exe", "/absolute.exe", "C:/foreign.exe", "COM1.dll", "LPT9", "legal/.env", "legal/a\u{7f}", "legal/a ", "a\\b"] {
            assert!(evidence::validate_payload_file(&evidence::PayloadFile { path:path.into(),size:1,sha256:"e".repeat(64) }).is_err());
        }
    }

    #[test]
    fn signed_wrong_identity_versions_payload_and_evidence_are_rejected() {
        let key = key(); let original = serde_json::to_value(manifest()).unwrap();
        for (field, values) in [
            ("channel", vec![json!("stable"), json!("beta"), json!("native-beta")]),
            ("identifier", vec![json!("com.zabor.desktop"), json!("com.zabor.desktop.beta")]),
            ("profileNamespace", vec![json!("zabor-desktop"), json!("zabor-desktop-native-beta"), json!("../private")]),
            ("version", vec![json!("3.8.0-rust"), json!("3.7.2-beta.1"), json!("3.7.2"), json!("3.7.2-private.0"), json!("3.7.2-private.01"), json!("3.7.2-private.2+build"), json!("65536.0.0-private.1")]),
            ("platform", vec![json!("linux")]), ("architecture", vec![json!("arm64")]),
            ("fixture", vec![json!(true)]), ("manifestVersion", vec![json!(2)]),
            ("commit", vec![json!("0".repeat(40)), json!("F".repeat(40))]),
            ("releaseManifestSha256", vec![json!("0".repeat(64)), json!("invalid")]),
            ("installationAcceptanceSha256", vec![json!(""), json!("0".repeat(64))]),
        ] {
            for value in values {
                let mut altered = original.clone(); altered[field] = value;
                let manifest = serde_json::from_value(altered).unwrap();
                assert!(matches!(verify(&key, &manifest), Err(Error::Policy)), "{field}");
            }
        }
        for (field, value) in [("name", json!("ZABOR-Native-Beta-3.8.0-rust-x64.zip")), ("name", json!("../setup.exe")),
            ("size", json!(0)), ("size", json!(MAX_INSTALLER_BYTES + 1)), ("sha256", json!("F".repeat(64))), ("unsigned", json!(false))] {
            let mut altered = original.clone(); altered["installer"][field] = value;
            assert!(matches!(verify(&key, &serde_json::from_value(altered).unwrap()), Err(Error::Policy)));
        }
    }

    #[test]
    fn signature_does_not_override_duplicate_unknown_or_wrong_json_types() {
        let key = key(); let raw = serde_json::to_string(&manifest()).unwrap();
        for suffix in [r#", "sequence":3}"#, r#", "unexpected":true}"#, r#", "profileNamespace":"zabor-desktop"}"#] {
            let raw = format!("{}{suffix}", &raw[..raw.len() - 1]).into_bytes();
            assert!(matches!(VerifiedPrivateRelease::verify(&raw, &sign(&key, &raw, MANIFEST_SIGNATURE_DOMAIN), &trust(&key), 150, 1), Err(Error::Json)));
        }
        for (field, value) in [("sequence", json!(1.5)), ("sequence", json!("2")), ("fixture", json!(0)), ("issuedAt", json!(-1))] {
            let mut altered = serde_json::to_value(manifest()).unwrap(); altered[field] = value;
            let raw = serde_json::to_vec(&altered).unwrap();
            assert!(matches!(VerifiedPrivateRelease::verify(&raw, &sign(&key, &raw, MANIFEST_SIGNATURE_DOMAIN), &trust(&key), 150, 1), Err(Error::Json)));
        }
        let mut altered = serde_json::to_value(manifest()).unwrap(); altered["installer"]["url"] = json!("https://foreign.invalid/setup.exe");
        let raw = serde_json::to_vec(&altered).unwrap();
        assert!(matches!(VerifiedPrivateRelease::verify(&raw, &sign(&key, &raw, MANIFEST_SIGNATURE_DOMAIN), &trust(&key), 150, 1), Err(Error::Json)));
    }

    #[test]
    fn freshness_replay_size_and_sequence_bounds_fail_closed() {
        let key = key(); let raw = serde_json::to_vec(&manifest()).unwrap(); let signature = sign(&key, &raw, MANIFEST_SIGNATURE_DOMAIN); let trusted = trust(&key);
        for now in [99, 200, u64::MAX] { assert!(matches!(VerifiedPrivateRelease::verify(&raw, &signature, &trusted, now, 1), Err(Error::Freshness))); }
        for floor in [2, 3, MAX_SEQUENCE + 1] { assert!(matches!(VerifiedPrivateRelease::verify(&raw, &signature, &trusted, 150, floor), Err(Error::Replay))); }
        for bytes in [Vec::new(), vec![b' '; MAX_MANIFEST_BYTES + 1]] {
            assert!(matches!(VerifiedPrivateRelease::verify(&bytes, &[], &trusted, 150, 1), Err(Error::Length)));
        }
        for (field, value) in [("sequence", json!(0)), ("sequence", json!(MAX_SEQUENCE + 1)),
            ("issuedAt", json!(MAX_SEQUENCE + 1)), ("expiresAt", json!(MAX_SEQUENCE + 1)),
            ("expiresAt", json!(100)), ("expiresAt", json!(100 + MAX_LIFETIME_SECONDS + 1)),
            ("dataSchema", json!(0)), ("maximumDataSchema", json!(1001)), ("minimumDataSchema", json!(2))] {
            let mut altered = serde_json::to_value(manifest()).unwrap(); altered[field] = value;
            assert!(matches!(verify(&key, &serde_json::from_value(altered).unwrap()), Err(Error::Policy)));
        }
    }

    #[test]
    fn private_numeric_order_rejects_noncanonical_versions_and_silent_cross_channel() {
        for version in ["v3.7.2-private.1", " 3.7.2-private.1", "3.7.2-private.1 ", "03.7.2-private.1", "3.7.2-private.01",
            "3.7.2-private.0", "3.7.2-private.1.extra", "3.7.2-private.1+meta", "3.7.2-rust", "3.7.2.1", "3.7.2"] {
            assert!(InstalledState::new(version, 1, 1).is_err(), "{version}");
        }
        assert_eq!(private_version("65535.65535.65535-private.65535"), Some([65535; 4]));
        assert!(InstalledState::new("3.7.2-private.1", 0, 0).is_err());
        assert!(InstalledState::new("3.7.2-private.1", 1001, 0).is_err());
        assert!(InstalledState::new("3.7.2-private.1", 1, MAX_SEQUENCE + 1).is_err());
    }

    #[test]
    fn prepare_rechecks_expiry_replay_numeric_upgrade_and_unchanged_schema() {
        let key = key();
        for current in ["3.7.2-private.2", "3.7.2-private.10", "3.8.0-private.1"] {
            assert!(matches!(verify(&key, &manifest()).unwrap().prepare(InstalledState::new(current, 1, 1).unwrap(), 150), Err(Error::Upgrade)));
        }
        assert!(matches!(verify(&key, &manifest()).unwrap().prepare(InstalledState::new("3.7.2-private.1", 1, 2).unwrap(), 150), Err(Error::Replay)));
        assert!(matches!(verify(&key, &manifest()).unwrap().prepare(InstalledState::new("3.7.2-private.1", 1, 1).unwrap(), 200), Err(Error::Freshness)));
        assert!(matches!(verify(&key, &manifest()).unwrap().prepare(InstalledState::new("3.7.2-private.1", 2, 1).unwrap(), 150), Err(Error::Upgrade)));
        let mut changed = manifest(); changed.maximum_data_schema = 2;
        assert!(matches!(verify(&key, &changed).unwrap().prepare(InstalledState::new("3.7.2-private.1", 1, 1).unwrap(), 150), Err(Error::Upgrade)));
        changed.data_schema = 2; changed.minimum_data_schema = 1;
        assert!(matches!(verify(&key, &changed).unwrap().prepare(InstalledState::new("3.7.2-private.1", 1, 1).unwrap(), 150), Err(Error::Upgrade)));
    }

    #[test]
    fn immutable_private_plan_preserves_only_private_namespaces_and_binds_exact_installer_bytes() {
        let key = key(); let plan = verify(&key, &manifest()).unwrap().prepare(InstalledState::new("3.7.2-private.1", 1, 1).unwrap(), 150).unwrap();
        assert_eq!(plan.target().manifest().version, "3.7.2-private.2"); assert_eq!(plan.data_schema(), 1);
        let preservation = plan.preservation();
        assert_eq!(preservation.identifier, IDENTIFIER); assert_eq!(preservation.executable, EXECUTABLE);
        assert_eq!(preservation.native_profile_relative, "zabor-desktop-hybrid-private/native-profile");
        assert_eq!(preservation.webview_relative, "zabor-desktop-hybrid-private/webview");
        assert!(preservation.keep_app_data); assert!(!preservation.permit_schema_change); assert!(!preservation.permit_import);
        assert!(plan.matches_installer_bytes(b"fixture")); assert!(!plan.matches_installer_bytes(b"fixturE")); assert!(!plan.matches_installer_bytes(b"fixture "));
    }

    #[test]
    fn numeric_revision_and_core_upgrades_are_ordered_without_string_or_native_version_fallback() {
        let key = key();
        for (current, candidate) in [("3.7.2-private.2", "3.7.2-private.10"), ("3.7.2-private.65535", "3.7.3-private.1"),
            ("3.9.9-private.2", "3.10.0-private.1"), ("3.7.2-private.2", "4.0.0-private.1")] {
            let mut manifest = manifest(); manifest.version = candidate.into();
            manifest.installer.name = format!("ZABOR-Hybrid-Private-{candidate}-x64-unsigned.exe");
            assert!(verify(&key, &manifest).unwrap().prepare(InstalledState::new(current, 1, 1).unwrap(), 150).is_ok());
        }
    }
}
