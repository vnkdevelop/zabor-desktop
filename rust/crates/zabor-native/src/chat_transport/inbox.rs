use super::{ChatTransportEvent, TransportMessage};
use std::collections::{BTreeSet, VecDeque};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use tokio::sync::{mpsc::error::TrySendError, Notify};

#[derive(Default)]
pub(super) struct EventInbox {
    entries: Mutex<VecDeque<TransportMessage>>,
    changed: Notify,
    closed: AtomicBool,
}

impl EventInbox {
    pub(super) fn try_send(
        &self,
        event: TransportMessage,
    ) -> Result<(), TrySendError<TransportMessage>> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if self.closed.load(Ordering::Acquire) {
            return Err(TrySendError::Closed(event));
        }
        if entries.len() >= 64 {
            return Err(TrySendError::Full(event));
        }
        entries.push_back(event);
        self.changed.notify_one();
        Ok(())
    }

    pub(super) async fn next(&self, blocked: &BTreeSet<String>) -> Option<TransportMessage> {
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let event = {
                let mut entries = self
                    .entries
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if self.closed.load(Ordering::Acquire) {
                    return None;
                }
                let index = entries.iter().position(|message| {
                    !message.lifetime.is_alive()
                        || !message.active.load(Ordering::Acquire)
                        || !matches!(&message.event, ChatTransportEvent::Binary(peer, _) if blocked.contains(peer))
                });
                index.and_then(|index| entries.remove(index))
            };
            if let Some(event) = event {
                return Some(event);
            }
            notified.await;
        }
    }

    #[cfg(test)]
    pub(super) async fn recv(&self) -> Option<TransportMessage> {
        self.next(&BTreeSet::new()).await
    }

    pub(super) fn close(&self) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.closed.store(true, Ordering::Release);
        entries.clear();
        self.changed.notify_waiters();
    }
}
