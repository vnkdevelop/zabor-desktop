use crate::audio_runtime::{AudioCleanup, AudioCleanupError};
use std::sync::{Arc, Weak};
use tokio_util::sync::CancellationToken;

pub(super) struct StreamCleanupOwner {
    pub(super) cleanup: Arc<AudioCleanup>,
    retired: CancellationToken,
}

impl Default for StreamCleanupOwner {
    fn default() -> Self {
        Self { cleanup: Arc::new(AudioCleanup::default()), retired: CancellationToken::new() }
    }
}

impl StreamCleanupOwner {
    pub(super) fn lease(self: &Arc<Self>) -> StreamCleanupLease {
        StreamCleanupLease { identity: Arc::downgrade(self), cleanup: self.cleanup.clone(), retired: self.retired.clone() }
    }
}

impl Drop for StreamCleanupOwner {
    fn drop(&mut self) {
        let _ = self.cleanup.seal();
        self.retired.cancel();
    }
}

#[derive(Clone)]
pub struct StreamCleanupLease {
    identity: Weak<StreamCleanupOwner>,
    cleanup: Arc<AudioCleanup>,
    retired: CancellationToken,
}

impl StreamCleanupLease {
    pub fn is_alive(&self) -> bool { self.identity.strong_count() > 0 }

    pub fn is_same(&self, other: &Self) -> bool {
        self.is_alive() && other.is_alive() && Weak::ptr_eq(&self.identity, &other.identity)
    }

    pub async fn wait_for_cleanup(&self) -> Result<(), AudioCleanupError> { self.cleanup.wait().await }

    pub async fn wait_for_retirement(&self) -> Result<(), AudioCleanupError> {
        self.retired.cancelled().await;
        self.wait_for_cleanup().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::timeout;

    #[tokio::test]
    async fn exact_voice_capture_retirement_is_weak_and_joins_held_native_work_without_a_live_sibling() {
        let runtime = Arc::new(AudioCleanup::default());
        let sibling = runtime.prepare_task().unwrap();
        let owner = Arc::new(StreamCleanupOwner::default());
        let other = Arc::new(StreamCleanupOwner::default());
        let lease = owner.lease();
        assert!(!lease.is_same(&other.lease()));
        let (started, entered) = tokio::sync::oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        runtime.prepare_task().unwrap().spawn_blocking_result_retained(owner.cleanup.prepare_task().unwrap(), move || {
            started.send(()).unwrap();
            held.recv_timeout(Duration::from_secs(3)).unwrap();
            Ok(())
        });
        entered.await.unwrap();
        drop(owner);
        assert!(!lease.is_alive());
        assert!(timeout(Duration::from_millis(40), lease.wait_for_retirement()).await.is_err());
        release.send(()).unwrap();
        timeout(Duration::from_secs(2), lease.wait_for_retirement()).await.unwrap().unwrap();
        assert!(timeout(Duration::from_millis(40), runtime.wait()).await.is_err());
        drop(sibling);
        runtime.wait().await.unwrap();
    }
}
