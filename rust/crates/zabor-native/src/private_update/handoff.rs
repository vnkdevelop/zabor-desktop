use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zabor_desktop_platform::install_handoff::{Receipt, Transfer};
use zabor_desktop_platform::install_transaction::{run_staged_installer, spawn_health_probe};

#[path = "ownership.rs"]
mod ownership;
pub use ownership::{Recovery, RecoveryDisposition};
pub use ownership::recovery::{reconcile_startup_recovery, verify_installed_tree};

pub fn require_idle_recovery() -> Result<(), Error> { ownership::require_idle() }

pub fn health_ack_digest(nonce: &[u8; 32], target_seal: &str, target_version: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"ZABOR-HYBRID-PRIVATE-HEALTH-ACK-V1\0");
    hash.update(nonce);
    hash.update(target_seal.as_bytes());
    hash.update(b"\0");
    hash.update(target_version.as_bytes());
    hash.finalize().into()
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Statement {
    schema_version: u32,
    installed_version: String,
    installer_path: PathBuf,
    statement_path: PathBuf,
    manifest: Vec<u8>,
    signature: Vec<u8>,
    evidence: Vec<u8>,
    acceptance: Vec<u8>,
}

impl Statement {
    fn verify(&self, trust: &TrustedManifestKey, installed_version: &str, profile_root: &Path,
        now: u64) -> Result<(UpgradePlan, super::super::evidence::VerifiedEvidence), Error> {
        if self.schema_version != 1 || self.installed_version != installed_version
            || self.installer_path.parent() != Some(profile_root)
            || self.statement_path.parent() != Some(profile_root)
            || !self.statement_path.file_name().is_some_and(|name| {
                let name = name.to_string_lossy();
                name.starts_with(".private-handoff-") && name.ends_with(".json")
                    && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
            })
            || !self.installer_path.file_name().is_some_and(|name| {
                let name = name.to_string_lossy();
                name.starts_with(".private-installer-") && name.ends_with(".exe")
                    && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
            }) { return Err(Error::InstalledState); }
        let release = VerifiedPrivateRelease::verify(&self.manifest, &self.signature, trust, now, 0)?;
        let evidence = super::super::evidence::VerifiedEvidence::verify(&release, &self.evidence, &self.acceptance)?;
        let installed = InstalledState::new(installed_version, release.manifest().data_schema, 0)?;
        Ok((release.prepare(installed, now)?, evidence))
    }
}

pub struct Sender {
    transfer: Transfer,
    installer: Arc<Mutex<StagedInstaller>>,
    _statement: RetainedInstaller,
    helper: super::super::snapshot::DetachedHelper,
    journal: ownership::Journal,
    committed: bool,
}

impl InstallerHandoff {
    pub fn transfer(&self, mut helper: super::super::snapshot::DetachedHelper, installed_version: &str, now: u64) -> Result<Sender, Error> {
        let started = std::time::Instant::now();
        if helper.verified().installation().version() != installed_version { return Err(Error::InstalledState); }
        helper.verified().require_original(&self.original)?;
        helper.verified().require_preentry()?;
        let mut installer = self.installer.lock().map_err(|_| Error::Storage)?;
        installer.revalidate()?;
        let target = installer.plan.target();
        if target.raw.is_empty() || target.signature.len() != 64
            || super::super::private_version(installed_version) != Some(installer.plan.installed.version) { return Err(Error::InstalledState); }
        let mut file = tempfile::Builder::new().prefix(".private-handoff-").suffix(".json")
            .tempfile_in(installer.stage_path().parent().ok_or(Error::Storage)?).map_err(|_| Error::Storage)?;
        let statement = Statement { schema_version: 1, installed_version: installed_version.into(),
            installer_path: installer.stage_path().into(), statement_path: file.path().into(), manifest: target.raw.clone(), signature: target.signature.clone(),
            evidence: installer.evidence.raw.clone(), acceptance: installer.evidence.acceptance.clone() };
        let raw = serde_json::to_vec(&statement).map_err(|_| Error::Json)?;
        if raw.len() > 40 * 1024 * 1024 { return Err(Error::Length); }
        file.write_all(&raw).map_err(|_| Error::Storage)?;
        file.as_file().sync_all().map_err(|_| Error::Storage)?;
        let mut statement = RetainedInstaller::retain(file, &Installer { name: String::new(), size: raw.len() as u64,
            sha256: super::super::digest(&raw), unsigned: true })?;
        let timestamp = now.checked_add(started.elapsed().as_secs()).ok_or(Error::Freshness)?;
        if !super::super::fresh(installer.plan.target().manifest(), timestamp) { return Err(Error::Freshness); }
        let mut journal = ownership::Journal::prepare(helper.verified(), &self.original, &statement, &installer, &raw)?;
        helper.retain_for_recovery();
        statement.path.disable_cleanup(true);
        installer.file.path.disable_cleanup(true);
        let mut files = vec![&statement.image, &installer.file.image];
        files.extend(installer.file._namespace.iter());
        let snapshot_pins = helper.verified().retained_pins()?;
        let transfer = Transfer::spawn_private_recorded(helper.verified().pin(), &self.original, &files,
            &snapshot_pins,
            |identity| journal.record_helper(identity).map_err(|_| "private-update-helper-ownership-required")).map_err(|_| Error::Storage)?;
        Ok(Sender { transfer, installer: self.installer.clone(), _statement: statement, helper, journal, committed: false })
    }
}

impl Sender {
    pub fn await_receipt(&mut self, timeout: Duration) -> Result<(), Error> {
        self.transfer.await_receipt(timeout).map_err(|_| Error::Storage)
    }

    pub fn commit(&mut self, now: u64) -> Result<(), Error> {
        if self.committed { return Err(Error::Policy); }
        let started = std::time::Instant::now();
        let mut installer = self.installer.lock().map_err(|_| Error::Storage)?;
        installer.revalidate()?;
        let timestamp = now.checked_add(started.elapsed().as_secs()).ok_or(Error::Freshness)?;
        if !super::super::fresh(installer.plan.target().manifest(), timestamp) { return Err(Error::Freshness); }
        self.transfer.require_commit().map_err(|_| Error::Storage)?;
        self.journal.commit_intent()?;
        self.committed = true;
        self.transfer.commit().map_err(|_| Error::Storage)?;
        Ok(())
    }

    pub fn cancel_and_wait(&mut self, timeout: Duration) -> Result<(), Error> {
        self.transfer.cancel_and_wait(timeout).map_err(|_| Error::Storage)?;
        if self.committed { return Err(Error::Policy); }
        self.journal.refuse(self.transfer.child())?;
        self.helper.reclaim_cleanup();
        self._statement.path.disable_cleanup(false);
        self.installer.lock().map_err(|_| Error::Storage)?.file.path.disable_cleanup(false);
        self.committed = false;
        Ok(())
    }

    pub fn recovery_disposition(&self) -> RecoveryDisposition { self.journal.disposition() }
}

impl Drop for Sender {
    fn drop(&mut self) {
        if !self.committed { let _ = self.cancel_and_wait(Duration::from_secs(15)); }
    }
}

pub struct Receiver {
    receipt: Receipt,
    installer: Option<RetainedInstaller>,
    plan: UpgradePlan,
    evidence: super::super::evidence::VerifiedEvidence,
    installed_version: String,
    _helper: Option<super::super::snapshot::VerifiedSnapshot>,
    _statement: Option<RetainedInstaller>,
    journal: Option<ownership::Journal>,
}

fn read(file: &mut File, limit: u64) -> Result<Vec<u8>, Error> {
    use std::io::Seek;
    let metadata = file.metadata().map_err(|_| Error::Storage)?;
    if !zabor_desktop_platform::install_lease::single_link_file(file) || metadata.len() == 0 || metadata.len() > limit { return Err(Error::Storage); }
    file.rewind().map_err(|_| Error::Storage)?;
    let mut raw = Vec::new();
    Read::by_ref(file).take(limit + 1).read_to_end(&mut raw).map_err(|_| Error::Storage)?;
    if raw.len() as u64 != metadata.len() { return Err(Error::Length); }
    Ok(raw)
}

impl Receiver {
    pub fn receive(receipt: Receipt, trust: &TrustedManifestKey, helper: super::super::snapshot::VerifiedSnapshot, now: u64) -> Result<Self, Error> {
        helper.require_inherited(receipt.snapshot_pins())?;
        helper.require_original(receipt.original())?;
        let profile_root = PathBuf::from(std::env::var_os("APPDATA").ok_or(Error::InstalledState)?)
            .join(super::super::PROFILE_NAMESPACE).join("native-profile");
        let (mut receiver, statement, raw) = Self::verify(receipt, trust, helper.installation().version(), &profile_root, now)?;
        receiver.journal = Some(ownership::Journal::receive(&helper, receiver.receipt.original(),
            receiver._statement.as_ref().ok_or(Error::Storage)?,
            receiver.installer.as_ref().ok_or(Error::Storage)?, (&statement, &raw),
            &receiver.evidence, &receiver.plan)?);
        receiver._helper = Some(helper);
        Ok(receiver)
    }

    fn verify(mut receipt: Receipt, trust: &TrustedManifestKey, installed_version: &str, profile_root: &Path,
        now: u64) -> Result<(Self, Statement, Vec<u8>), Error> {
        let started = std::time::Instant::now();
        if receipt.files().len() < 3 { return Err(Error::Storage); }
        let raw = read(&mut receipt.files()[0], 40 * 1024 * 1024)?;
        let statement: Statement = serde_json::from_slice(&raw).map_err(|_| Error::Json)?;
        let (plan, evidence) = statement.verify(trust, installed_version, profile_root, now)?;
        let namespace = pin_namespace(profile_root)?;
        let mut files = receipt.take_files();
        let file = files.remove(1);
        let statement_file = files.remove(0);
        if files.iter().any(|file| !file.metadata().is_ok_and(|metadata| metadata.is_dir())) { return Err(Error::Storage); }
        drop(files);
        let mut options = OpenOptions::new();
        use std::os::windows::fs::OpenOptionsExt;
        options.read(true).share_mode(1).custom_flags(0x00200000);
        let statement_image = options.open(&statement.statement_path).map_err(|_| Error::Storage)?;
        if !zabor_desktop_platform::install_handoff::same_file(&statement_file, &statement_image) { return Err(Error::Storage); }
        drop(statement_file);
        let mut statement_path = tempfile::TempPath::try_from_path(&statement.statement_path).map_err(|_| Error::Storage)?;
        statement_path.disable_cleanup(true);
        let retained_statement = RetainedInstaller { image: statement_image, path: statement_path, _namespace: pin_namespace(profile_root)? };
        let path_file = options.open(&statement.installer_path).map_err(|_| Error::Storage)?;
        if !zabor_desktop_platform::install_handoff::same_file(&file, &path_file) { return Err(Error::Storage); }
        drop(file);
        let mut path = tempfile::TempPath::try_from_path(&statement.installer_path).map_err(|_| Error::Storage)?;
        path.disable_cleanup(true);
        let mut installer = RetainedInstaller { image: path_file, path, _namespace: namespace };
        installer.revalidate(&plan.target().manifest().installer)?;
        let timestamp = now.checked_add(started.elapsed().as_secs()).ok_or(Error::Freshness)?;
        if !super::super::fresh(plan.target().manifest(), timestamp) { return Err(Error::Freshness); }
        Ok((Self { receipt, installer: Some(installer), plan, evidence, installed_version: installed_version.into(),
            _helper: None, _statement: Some(retained_statement), journal: None }, statement, raw))
    }

    pub fn acknowledge(&mut self, timeout: Duration) -> Result<(), Error> {
        if self.journal.is_none() { return Err(Error::Storage); }
        self.receipt.acknowledge(timeout).map_err(|_| Error::Storage)
    }

    pub fn after_original_exit(&mut self, timeout: Duration, now: u64) -> Result<(), Error> {
        let started = std::time::Instant::now();
        self.journal.as_mut().ok_or(Error::Storage)?.require_commit()?;
        let completion = self.receipt.wait_original(timeout);
        completion.map_err(|error| match error {
            "private-update-original-process-drain-failed" => Error::InstalledState,
            "private-update-handoff-timeout" => Error::Busy,
            _ => Error::Storage,
        })?;
        self.installer.as_mut().ok_or(Error::Storage)?.revalidate(&self.plan.target().manifest().installer)?;
        let timestamp = now.checked_add(started.elapsed().as_secs()).ok_or(Error::Freshness)?;
        if !super::super::fresh(self.plan.target().manifest(), timestamp) { return Err(Error::Freshness); }
        let installer_parent = self.installer.as_ref().ok_or(Error::Storage)?.path.parent().ok_or(Error::Storage)?;
        let profile = Profile::open(installer_parent).map_err(|_| Error::Storage)?;
        let state = profile.private_update_state().map_err(|_| Error::Storage)?.ok_or(Error::Replay)?;
        let release = self.plan.target();
        if state.highest_sequence != release.manifest().sequence || state.manifest_sha256 != release.manifest_sha256()
            || state.version != release.manifest().version || state.data_schema != self.plan.data_schema()
            || super::super::private_version(&self.installed_version) != Some(self.plan.installed.version) { return Err(Error::Replay); }
        let timestamp = now.checked_add(started.elapsed().as_secs()).ok_or(Error::Freshness)?;
        if !super::super::fresh(release.manifest(), timestamp) { return Err(Error::Freshness); }
        Ok(())
    }

    pub fn execute_upgrade(&mut self, trust: &TrustedManifestKey, now: u64) -> Result<PathBuf, Error> {
        let started = std::time::Instant::now();
        self.installer.as_mut().ok_or(Error::Storage)?.revalidate(&self.plan.target().manifest().installer)?;
        let timestamp = now.checked_add(started.elapsed().as_secs()).ok_or(Error::Freshness)?;
        if !super::super::fresh(self.plan.target().manifest(), timestamp) { return Err(Error::Freshness); }
        let installed_root = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(Error::InstalledState)?)
            .join("Programs/ZABOR Hybrid Private");
        let installed_exe = installed_root.join(super::super::EXECUTABLE);
        let ownership = {
            let journal = self.journal.as_mut().ok_or(Error::Storage)?;
            journal.require_commit()?;
            journal.ownership().clone()
        };
        let mut journal = self.journal.take().ok_or(Error::Storage)?;
        journal.begin_installing()?;
        let rollback = |installer: &mut Option<RetainedInstaller>, statement: &mut Option<RetainedInstaller>, journal: &mut ownership::Journal| -> Result<(), Error> {
            drop(installer.take());
            drop(statement.take());
            journal.ensure_rollback()?;
            ownership::recovery::rollback_to_previous_at(&installed_root, &ownership.rollback_root, &ownership, trust, true)?;
            journal.record_rolled_back()?;
            Ok(())
        };
        if run_staged_installer(&ownership.installer.path, ownership.installer.identity.file_identity(), Duration::from_secs(300)).is_err() {
            rollback(&mut self.installer, &mut self._statement, &mut journal)?;
            self.journal = Some(journal);
            return Err(Error::InstalledState);
        }
        if verify_installed_tree(&installed_root, trust, &ownership.target_version, &ownership.target_seal, Some(&ownership.target_uninstaller_sha256)).is_err() {
            rollback(&mut self.installer, &mut self._statement, &mut journal)?;
            self.journal = Some(journal);
            return Err(Error::Payload);
        }
        journal.begin_verifying()?;
        let mut nonce = [0_u8; 32];
        if getrandom::fill(&mut nonce).is_err() {
            rollback(&mut self.installer, &mut self._statement, &mut journal)?;
            self.journal = Some(journal);
            return Err(Error::Storage);
        }
        let expected_ack = health_ack_digest(&nonce, &ownership.target_seal, &ownership.target_version);
        if spawn_health_probe(&installed_exe, nonce, &ownership.target_seal, &ownership.target_version, expected_ack, Duration::from_secs(60)).is_err() {
            rollback(&mut self.installer, &mut self._statement, &mut journal)?;
            self.journal = Some(journal);
            return Err(Error::InstalledState);
        }
        journal.record_healthy()?;
        drop(self.installer.take());
        drop(self._statement.take());
        match std::fs::symlink_metadata(&ownership.rollback_root) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Ok(_) => {
                verify_installed_tree(&ownership.rollback_root, trust, &ownership.installed_version, &ownership.installation_seal, None)?;
                ownership::recovery::delete_verified_tree(&ownership.rollback_root)?;
            }
            Err(_) => return Err(Error::Storage),
        }
        ownership::recovery::delete_staged_file_if_present(&ownership.installer.path, ownership.installer.identity.file_identity())?;
        ownership::recovery::delete_staged_file_if_present(&ownership.statement.path, ownership.statement.identity.file_identity())?;
        journal.record_committed()?;
        self.journal = Some(journal);
        Ok(installed_exe)
    }

    pub fn plan(&self) -> &UpgradePlan { &self.plan }
    pub fn evidence(&self) -> &super::super::evidence::VerifiedEvidence { &self.evidence }
    pub fn recovery_disposition(&self) -> RecoveryDisposition {
        self.journal.as_ref().map_or(RecoveryDisposition::RetainUnknown, ownership::Journal::disposition)
    }
}

#[cfg(test)]
#[path = "handoff_tests.rs"]
mod tests;
