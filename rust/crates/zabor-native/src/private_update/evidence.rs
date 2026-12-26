use super::{Error, VerifiedPrivateRelease};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PayloadFile {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReleaseManifest {
    schema_version: u32,
    channel: String,
    identifier: String,
    version: String,
    fixture: bool,
    source: serde_json::Value,
    build: serde_json::Value,
    payload: Vec<PayloadFile>,
    evidence: serde_json::Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Acceptance {
    schema_version: u32,
    kind: String,
    fixture: bool,
    release_manifest_sha256: String,
    installer_sha256: String,
    uninstaller_sha256: String,
    checks: Vec<String>,
}

pub struct VerifiedEvidence {
    payload: Vec<PayloadFile>,
    uninstaller_sha256: String,
    pub(super) raw: Vec<u8>,
    pub(super) acceptance: Vec<u8>,
}

impl VerifiedEvidence {
    pub fn verify(release: &VerifiedPrivateRelease, raw: &[u8], acceptance: &[u8]) -> Result<Self, Error> {
        let signed = release.manifest();
        if raw.is_empty() || raw.len() > 8 * 1024 * 1024 || acceptance.is_empty()
            || acceptance.len() > super::MAX_MANIFEST_BYTES
            || format!("{:x}", Sha256::digest(raw)) != signed.release_manifest_sha256
            || format!("{:x}", Sha256::digest(acceptance)) != signed.installation_acceptance_sha256 { return Err(Error::Payload); }
        let manifest: ReleaseManifest = serde_json::from_slice(raw).map_err(|_| Error::Json)?;
        let acceptance_raw = acceptance;
        let acceptance: Acceptance = serde_json::from_slice(acceptance_raw).map_err(|_| Error::Json)?;
        if manifest.schema_version != 1 || manifest.channel != super::CHANNEL || manifest.identifier != super::IDENTIFIER
            || manifest.version != signed.version || manifest.fixture
            || manifest.source.get("commit").and_then(|value| value.as_str()) != Some(&signed.commit)
            || manifest.build.get("profile").and_then(|value| value.as_str()) != Some("release")
            || manifest.build.get("target").and_then(|value| value.as_str()) != Some("x86_64-pc-windows-msvc")
            || manifest.build.get("configuration").and_then(|value| value.as_str()) != Some("src-tauri/tauri.private.conf.json")
            || manifest.build.get("locked").and_then(|value| value.as_bool()) != Some(true)
            || manifest.build.get("offline").and_then(|value| value.as_bool()) != Some(true)
            || manifest.build.get("defaultFeatures").and_then(|value| value.as_bool()) != Some(false)
            || manifest.build.get("frontend").and_then(|value| value.as_str()) != Some("dist/hybrid-private")
            || manifest.build.get("features") != Some(&serde_json::json!(["account-bridge", "neural-dsp"]))
            || !manifest.evidence.is_object() || manifest.payload.is_empty() || manifest.payload.len() > 2048
            || acceptance.schema_version != 1 || acceptance.kind != "hybrid-private-installation-acceptance" || acceptance.fixture
            || acceptance.release_manifest_sha256 != signed.release_manifest_sha256
            || acceptance.installer_sha256 != signed.installer.sha256 || !super::hex_digest(&acceptance.uninstaller_sha256, 64)
            || ["install", "reinstall", "uninstall", "stable-preservation", "private-data-preservation"].iter()
                .any(|name| !acceptance.checks.iter().any(|value| value == name)) { return Err(Error::Policy); }
        let mut paths = BTreeSet::new();
        for file in &manifest.payload {
            validate_payload_file(file)?;
            if !paths.insert(file.path.to_ascii_lowercase()) { return Err(Error::Policy); }
        }
        if !paths.contains(super::EXECUTABLE) { return Err(Error::Policy); }
        Ok(Self { payload: manifest.payload, uninstaller_sha256: acceptance.uninstaller_sha256, raw: raw.to_vec(), acceptance: acceptance_raw.to_vec() })
    }

    pub fn payload(&self) -> &[PayloadFile] { &self.payload }
    pub fn uninstaller_sha256(&self) -> &str { &self.uninstaller_sha256 }
}

pub fn validate_payload_file(file: &PayloadFile) -> Result<(), Error> {
    if !valid_path(&file.path) || file.size == 0 || file.size > super::MAX_INSTALLER_BYTES
        || !super::hex_digest(&file.sha256, 64) { return Err(Error::Policy); }
    Ok(())
}

fn valid_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= 220 && path.is_ascii()
        && !path.bytes().any(|byte| byte < 32 || byte == 127 || b"\\:$\"<>|?*%&!^".contains(&byte))
        && path.split('/').all(|part| !part.is_empty() && part != "." && part != ".."
            && !part.ends_with(['.', ' ']) && !part.starts_with(".env")
            && {
                let stem = part.split('.').next().unwrap_or("").to_ascii_lowercase();
                !matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
                    && !(stem.len() == 4 && (stem.starts_with("com") || stem.starts_with("lpt")) && stem.as_bytes()[3].is_ascii_digit())
            })
}
