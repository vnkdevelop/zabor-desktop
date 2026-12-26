use super::{Profile, ProfileError};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrivateUpdateState {
    pub schema_version: u32,
    pub highest_sequence: u64,
    pub manifest_sha256: String,
    pub version: String,
    pub data_schema: u32,
}

impl PrivateUpdateState {
    fn valid(&self) -> bool {
        self.schema_version == 1 && self.highest_sequence > 0
            && self.highest_sequence <= crate::private_update::MAX_SEQUENCE
            && self.manifest_sha256.len() == 64
            && self.manifest_sha256.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            && self.manifest_sha256.bytes().any(|byte| byte != b'0')
            && crate::private_update::InstalledState::new(&self.version, self.data_schema, self.highest_sequence).is_ok()
    }
}

impl Profile {
    pub fn private_update_floor(&self, release: &crate::private_update::VerifiedPrivateRelease) -> Result<u64, ProfileError> {
        let _guard = self.session_lock()?;
        let Some(state) = self.read_private_update_state()? else { return Ok(0); };
        let manifest = release.manifest();
        if state.data_schema != manifest.data_schema
            || crate::private_update::private_version(&manifest.version) < crate::private_update::private_version(&state.version) {
            return Err(ProfileError::Storage);
        }
        if manifest.sequence == state.highest_sequence && release.manifest_sha256() == state.manifest_sha256
            && manifest.version == state.version {
            return Ok(state.highest_sequence - 1);
        }
        Ok(state.highest_sequence)
    }

    pub fn private_update_state(&self) -> Result<Option<PrivateUpdateState>, ProfileError> {
        let _guard = self.session_lock()?;
        self.read_private_update_state()
    }

    fn read_private_update_state(&self) -> Result<Option<PrivateUpdateState>, ProfileError> {
        let Some(bytes) = self.read_secret("private-update.enc")? else { return Ok(None); };
        let state: PrivateUpdateState = serde_json::from_slice(&bytes).map_err(|_| ProfileError::Storage)?;
        if !state.valid() { return Err(ProfileError::Storage); }
        Ok(Some(state))
    }

    pub fn reserve_private_update(&self, release: &crate::private_update::VerifiedPrivateRelease,
        installed_version: &str, data_schema: u32, now: u64) -> Result<PrivateUpdateState, ProfileError> {
        let _guard = self.session_lock()?;
        let previous = self.read_private_update_state()?;
        let highest = previous.as_ref().map_or(0, |state| state.highest_sequence);
        let manifest = release.manifest();
        if !crate::private_update::fresh(manifest, now)
            || manifest.data_schema != data_schema || manifest.minimum_data_schema != data_schema
            || manifest.maximum_data_schema != data_schema
            || crate::private_update::private_version(&manifest.version)
                <= crate::private_update::private_version(installed_version)
            || crate::private_update::InstalledState::new(installed_version, data_schema, highest).is_err() {
            return Err(ProfileError::Storage);
        }
        if let Some(previous) = previous.as_ref() {
            if previous.highest_sequence == manifest.sequence && previous.manifest_sha256 == release.manifest_sha256()
                && previous.version == manifest.version && previous.data_schema == data_schema { return Ok(previous.clone()); }
            if manifest.sequence <= highest || previous.data_schema != data_schema
                || crate::private_update::private_version(&manifest.version) < crate::private_update::private_version(&previous.version) {
                return Err(ProfileError::Storage);
            }
        }
        let state = PrivateUpdateState { schema_version: 1, highest_sequence: manifest.sequence,
            manifest_sha256: release.manifest_sha256().into(), version: manifest.version.clone(), data_schema };
        let bytes = serde_json::to_vec(&state).map_err(|_| ProfileError::Storage)?;
        self.write_secret("private-update.enc", &bytes)?;
        if self.read_private_update_state()?.as_ref() != Some(&state) { return Err(ProfileError::Storage); }
        Ok(state)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use p256::ecdsa::{signature::Signer, Signature, SigningKey};
    use sha2::{Digest, Sha256};
    use crate::private_update::{PrivateUpdateManifest, TrustedManifestKey, VerifiedPrivateRelease};

    fn release(sequence: u64) -> VerifiedPrivateRelease {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).unwrap();
        let key = SigningKey::from_slice(&bytes).unwrap();
        let public = key.verifying_key().to_encoded_point(false);
        let trust = TrustedManifestKey::from_pinned_sec1(public.as_bytes(), &format!("{:x}", Sha256::digest(public.as_bytes()))).unwrap();
        let manifest: PrivateUpdateManifest = serde_json::from_value(serde_json::json!({
            "manifestVersion":1,"channel":"hybrid-private-local","identifier":"com.zabor.hybrid-private",
            "profileNamespace":"zabor-desktop-hybrid-private","version":"3.7.2-private.2","platform":"win32","architecture":"x64",
            "fixture":false,"commit":format!("{:x}", Sha256::digest(public.as_bytes()))[..40],"sequence":sequence,"issuedAt":100,"expiresAt":200,
            "dataSchema":1,"minimumDataSchema":1,"maximumDataSchema":1,"releaseManifestSha256":"a".repeat(64),
            "installationAcceptanceSha256":"b".repeat(64),"installer":{"name":"ZABOR-Hybrid-Private-3.7.2-private.2-x64-unsigned.exe",
            "size":1,"sha256":"c".repeat(64),"unsigned":true}
        })).unwrap();
        let raw = serde_json::to_vec(&manifest).unwrap();
        let message = [crate::private_update::MANIFEST_SIGNATURE_DOMAIN, raw.as_slice()].concat();
        let signature: Signature = key.sign(&message);
        let signature = signature.normalize_s().unwrap_or(signature);
        VerifiedPrivateRelease::verify(&raw, signature.to_bytes().as_slice(), &trust, 110, 0).unwrap()
    }

    #[test]
    fn dpapi_high_water_survives_reopen_and_never_resets_on_replay_or_corruption() {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-update-state-").tempdir().unwrap();
        let profile = Profile::open(root.path()).unwrap();
        assert_eq!(profile.private_update_state().unwrap(), None);
        let reserved = profile.reserve_private_update(&release(2), "3.7.2-private.1", 1, 110).unwrap();
        assert!(profile.reserve_private_update(&release(2), "3.7.2-private.1", 1, 110).is_err());
        drop(profile);
        let profile = Profile::open(root.path()).unwrap();
        assert_eq!(profile.private_update_state().unwrap(), Some(reserved));
        assert!(profile.reserve_private_update(&release(3), "3.7.2-private.1", 1, 200).is_err());
        assert!(profile.reserve_private_update(&release(3), "3.7.2-private.1", 2, 110).is_err());
        std::fs::write(root.path().join("private-update.enc"), b"corrupt").unwrap();
        assert!(profile.private_update_state().is_err());
        assert!(profile.reserve_private_update(&release(4), "3.7.2-private.1", 1, 110).is_err());
        assert_eq!(std::fs::read(root.path().join("private-update.enc")).unwrap(), b"corrupt");
    }

    #[test]
    fn only_exact_previously_authenticated_manifest_can_retry_without_lowering_high_water() {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-update-retry-").tempdir().unwrap();
        let profile = Profile::open(root.path()).unwrap();
        let original = release(2);
        let reserved = profile.reserve_private_update(&original, "3.7.2-private.1", 1, 110).unwrap();
        assert_eq!(profile.private_update_floor(&original).unwrap(), 1);
        assert_eq!(profile.reserve_private_update(&original, "3.7.2-private.1", 1, 110).unwrap(), reserved);
        let replacement = release(2);
        assert_eq!(profile.private_update_floor(&replacement).unwrap(), 2);
        assert!(profile.reserve_private_update(&replacement, "3.7.2-private.1", 1, 110).is_err());
        assert!(profile.reserve_private_update(&original, "3.7.2-private.1", 1, 200).is_err());
        assert_eq!(profile.private_update_state().unwrap(), Some(reserved));
    }
}
