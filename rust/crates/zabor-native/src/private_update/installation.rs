use super::{Error, TrustedManifestKey, evidence::PayloadFile};
use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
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

pub struct VerifiedInstallation {
    version: String,
    payload: Vec<PayloadFile>,
    raw: Vec<u8>,
    signature: Vec<u8>,
    seal: String,
}

impl VerifiedInstallation {
    pub fn verify(raw: &[u8], signature: &[u8], trust: &TrustedManifestKey, version: &str) -> Result<Self, Error> {
        trust.verify_installation(raw, signature)?;
        super::InstalledState::new(version, 1, 0)?;
        let manifest: Manifest = serde_json::from_slice(raw).map_err(|_| Error::Json)?;
        if manifest.schema_version != 1 || manifest.channel != super::CHANNEL
            || manifest.identifier != super::IDENTIFIER || manifest.version != version || manifest.fixture
            || !manifest.source.is_object() || !manifest.evidence.is_object()
            || manifest.build.get("profile").and_then(|value| value.as_str()) != Some("release")
            || manifest.build.get("target").and_then(|value| value.as_str()) != Some("x86_64-pc-windows-msvc")
            || manifest.build.get("configuration").and_then(|value| value.as_str()) != Some("src-tauri/tauri.private.conf.json")
            || manifest.build.get("frontend").and_then(|value| value.as_str()) != Some("dist/hybrid-private")
            || manifest.build.get("features") != Some(&serde_json::json!(["account-bridge", "neural-dsp"]))
            || manifest.build.get("locked").and_then(|value| value.as_bool()) != Some(true)
            || manifest.build.get("offline").and_then(|value| value.as_bool()) != Some(true)
            || manifest.build.get("defaultFeatures").and_then(|value| value.as_bool()) != Some(false)
            || manifest.payload.is_empty() || manifest.payload.len() > 2048 { return Err(Error::Policy); }
        let mut names = BTreeSet::new();
        for record in &manifest.payload {
            super::evidence::validate_payload_file(record)?;
            let name = record.path.to_ascii_lowercase();
            if matches!(name.split('/').next(), Some(".private-admission.json" | ".private-admission.sig" | ".private-owner"))
                || !names.insert(name) { return Err(Error::Policy); }
        }
        if !manifest.payload.iter().any(|record| record.path == super::EXECUTABLE) { return Err(Error::Policy); }
        for name in &names {
            for (index, byte) in name.bytes().enumerate() {
                if byte == b'/' && names.contains(&name[..index]) { return Err(Error::Policy); }
            }
        }
        Ok(Self { version: version.into(), payload: manifest.payload, raw: raw.to_vec(), signature: signature.to_vec(), seal: super::digest(raw) })
    }

    pub fn version(&self) -> &str { &self.version }
    pub fn payload(&self) -> &[PayloadFile] { &self.payload }
    pub fn raw(&self) -> &[u8] { &self.raw }
    pub fn signature(&self) -> &[u8] { &self.signature }
    pub fn seal(&self) -> &str { &self.seal }
}
