use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CriticalAction {
    Leave,
    Logout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntentScope {
    Session,
    Voice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntentTicket {
    owner: u64,
    voice: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceLeaveCompletion {
    pub ticket: IntentTicket,
    pub channel_hint_sent: bool,
    pub stream_hint_sent: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogoutCompletion {
    pub ticket: IntentTicket,
    pub session_cleared: bool,
    pub cleanup_complete: bool,
}

type LeaveCompletionReceiver = watch::Receiver<Option<VoiceLeaveCompletion>>;
type CriticalAdmission = (IntentTicket, Option<LeaveCompletionReceiver>);

#[derive(Default)]
struct State {
    owner: u64,
    voice: u64,
    pending: Option<CriticalAction>,
    changed: CancellationToken,
    owner_stop: CancellationToken,
    leave_reply: Option<(IntentTicket, watch::Sender<Option<VoiceLeaveCompletion>>)>,
    logout_reply: Option<(IntentTicket, watch::Sender<Option<LogoutCompletion>>)>,
    logout_active: Option<IntentTicket>,
}

#[derive(Default)]
pub struct CriticalIntents {
    state: Mutex<State>,
    channel_epoch: AtomicU64,
}

impl CriticalIntents {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn ticket(&self) -> IntentTicket {
        let state = self.state();
        IntentTicket {
            owner: state.owner,
            voice: state.voice,
        }
    }

    pub fn channel_epoch(&self) -> u64 {
        self.channel_epoch.load(Ordering::Acquire)
    }

    pub(crate) fn advance_channel_epoch(&self) {
        self.channel_epoch.fetch_add(1, Ordering::AcqRel);
    }

    pub fn request(&self, action: CriticalAction) {
        self.request_for(None, IntentScope::Session, action, false, None);
    }

    pub fn request_if_current(&self, ticket: IntentTicket, action: CriticalAction) -> bool {
        self.request_for(Some(ticket), IntentScope::Session, action, false, None)
            .is_some()
    }

    pub fn request_voice_leave(&self, ticket: IntentTicket) -> bool {
        self.request_for(
            Some(ticket),
            IntentScope::Voice,
            CriticalAction::Leave,
            false,
            None,
        )
        .is_some()
    }

    pub(crate) fn request_voice_leave_with_reply(
        &self,
        ticket: IntentTicket,
    ) -> Option<(IntentTicket, LeaveCompletionReceiver)> {
        let (ticket, receiver) = self.request_for(
            Some(ticket),
            IntentScope::Voice,
            CriticalAction::Leave,
            true,
            None,
        )?;
        Some((ticket, receiver?))
    }

    pub(crate) fn complete_voice_leave(
        &self,
        ticket: IntentTicket,
        channel_hint_sent: bool,
        stream_hint_sent: bool,
    ) -> bool {
        let state = self.state();
        if state.owner == u64::MAX
            || state.voice == u64::MAX
            || state.owner != ticket.owner
            || state.voice != ticket.voice
            || state.pending.is_some()
        {
            return false;
        }
        let Some((original, reply)) = &state.leave_reply else {
            return false;
        };
        if *original != ticket || reply.borrow().is_some() {
            return false;
        }
        reply.send_replace(Some(VoiceLeaveCompletion {
            ticket,
            channel_hint_sent,
            stream_hint_sent,
        }));
        true
    }

    pub(crate) fn release_voice_leave_reply(&self, ticket: IntentTicket) {
        let mut state = self.state();
        if state
            .leave_reply
            .as_ref()
            .is_some_and(|(original, _)| *original == ticket)
        {
            state.leave_reply = None;
        }
    }

    pub(crate) fn request_logout_with_reply(
        &self,
        ticket: IntentTicket,
    ) -> Option<(IntentTicket, watch::Receiver<Option<LogoutCompletion>>)> {
        {
            let mut state = self.state();
            if state.owner == u64::MAX || state.owner != ticket.owner {
                return None;
            }
            if state.pending == Some(CriticalAction::Logout)
                || state
                    .logout_active
                    .is_some_and(|active| active.owner == ticket.owner)
            {
                if let Some((original, sender)) = &state.logout_reply {
                    return Some((*original, sender.subscribe()));
                }
                let original = state.logout_active.unwrap_or(IntentTicket {
                    owner: state.owner,
                    voice: state.voice,
                });
                let (sender, receiver) = watch::channel(None);
                state.logout_reply = Some((original, sender));
                return Some((original, receiver));
            }
        }
        let (sender, receiver) = watch::channel(None);
        let (ticket, _) = self.request_for(
            Some(ticket),
            IntentScope::Session,
            CriticalAction::Logout,
            false,
            Some(sender),
        )?;
        Some((ticket, receiver))
    }

    pub(crate) fn mark_logout_started(&self, ticket: IntentTicket) {
        let mut state = self.state();
        if state.owner == ticket.owner
            && state.owner != u64::MAX
            && state.pending != Some(CriticalAction::Logout)
        {
            state.logout_active = Some(ticket);
        }
    }

    pub(crate) fn prepare_logout_completion(&self, ticket: IntentTicket) -> bool {
        let mut state = self.state();
        if state.owner != ticket.owner
            || state.owner == u64::MAX
            || state.pending == Some(CriticalAction::Logout)
        {
            return false;
        }
        let observed = state
            .logout_reply
            .as_ref()
            .is_some_and(|(original, reply)| {
                original.owner == ticket.owner && reply.borrow().is_none()
            });
        if !observed {
            state.logout_active = None;
        }
        observed
    }

    pub(crate) fn complete_logout(
        &self,
        ticket: IntentTicket,
        session_cleared: bool,
        cleanup_complete: bool,
    ) -> bool {
        let mut state = self.state();
        if state.owner == u64::MAX
            || state.owner != ticket.owner
            || state.pending == Some(CriticalAction::Logout)
        {
            return false;
        }
        state.logout_active = None;
        let Some((original, reply)) = &state.logout_reply else {
            return false;
        };
        if original.owner != ticket.owner || reply.borrow().is_some() {
            return false;
        }
        reply.send_replace(Some(LogoutCompletion {
            ticket: *original,
            session_cleared,
            cleanup_complete,
        }));
        true
    }

    pub(crate) fn release_logout_reply(&self, ticket: IntentTicket) {
        let mut state = self.state();
        if state
            .logout_reply
            .as_ref()
            .is_some_and(|(original, sender)| *original == ticket && sender.receiver_count() <= 1)
        {
            state.logout_reply = None;
        }
    }

    fn request_for(
        &self,
        ticket: Option<IntentTicket>,
        scope: IntentScope,
        action: CriticalAction,
        tracked: bool,
        logout_reply: Option<watch::Sender<Option<LogoutCompletion>>>,
    ) -> Option<CriticalAdmission> {
        let (changed, owner_stop, admitted, completion) = {
            let mut state = self.state();
            if (tracked && state.voice >= u64::MAX - 1)
                || (logout_reply.is_some()
                    && (state.owner >= u64::MAX - 1 || state.voice >= u64::MAX - 1))
                || ticket.is_some_and(|ticket| {
                    state.owner == u64::MAX
                        || ticket.owner != state.owner
                        || state.pending == Some(CriticalAction::Logout)
                        || (scope == IntentScope::Voice
                            && (state.voice == u64::MAX
                                || ticket.voice != state.voice
                                || state.pending.is_some()))
                })
            {
                return None;
            }
            state.voice = state.voice.saturating_add(1);
            let owner_stop = if action == CriticalAction::Logout {
                state.owner = state.owner.saturating_add(1);
                Some(std::mem::replace(
                    &mut state.owner_stop,
                    CancellationToken::new(),
                ))
            } else {
                None
            };
            if state.pending != Some(CriticalAction::Logout) {
                state.pending = Some(action);
            }
            state.leave_reply = None;
            let admitted = IntentTicket {
                owner: state.owner,
                voice: state.voice,
            };
            if action == CriticalAction::Logout {
                state.logout_reply = logout_reply.map(|sender| (admitted, sender));
                state.logout_active = None;
            }
            let completion = if tracked {
                let (sender, receiver) = watch::channel(None);
                state.leave_reply = Some((admitted, sender));
                Some(receiver)
            } else {
                None
            };
            (
                std::mem::replace(&mut state.changed, CancellationToken::new()),
                owner_stop,
                admitted,
                completion,
            )
        };
        if let Some(owner_stop) = owner_stop {
            owner_stop.cancel();
        }
        changed.cancel();
        Some((admitted, completion))
    }

    pub fn session_token(&self, ticket: IntentTicket) -> CancellationToken {
        let state = self.state();
        if state.owner == u64::MAX
            || ticket.owner != state.owner
            || state.pending == Some(CriticalAction::Logout)
        {
            let stop = CancellationToken::new();
            stop.cancel();
            stop
        } else {
            state.owner_stop.child_token()
        }
    }

    pub fn voice_token(&self, ticket: IntentTicket) -> CancellationToken {
        let state = self.state();
        if state.owner == u64::MAX
            || state.voice == u64::MAX
            || ticket.owner != state.owner
            || ticket.voice != state.voice
            || state.pending.is_some()
        {
            let stop = CancellationToken::new();
            stop.cancel();
            stop
        } else {
            state.changed.child_token()
        }
    }

    pub fn voice_context(&self, ticket: IntentTicket) -> IntentTicket {
        IntentTicket {
            owner: ticket.owner,
            voice: self.state().voice,
        }
    }

    pub fn is_current(&self, ticket: IntentTicket, scope: IntentScope) -> bool {
        let state = self.state();
        state.owner != u64::MAX
            && ticket.owner == state.owner
            && state.pending != Some(CriticalAction::Logout)
            && (scope == IntentScope::Session
                || (state.voice != u64::MAX
                    && ticket.voice == state.voice
                    && state.pending.is_none()))
    }

    pub fn commit<T>(
        &self,
        ticket: IntentTicket,
        scope: IntentScope,
        commit: impl FnOnce() -> T,
    ) -> Option<T> {
        let state = self.state();
        if state.owner == u64::MAX
            || ticket.owner != state.owner
            || state.pending == Some(CriticalAction::Logout)
            || (scope == IntentScope::Voice
                && (state.voice == u64::MAX
                    || ticket.voice != state.voice
                    || state.pending.is_some()))
        {
            return None;
        }
        Some(commit())
    }

    pub async fn next(&self) -> CriticalAction {
        loop {
            let changed = {
                let mut state = self.state();
                if let Some(action) = state.pending.take() {
                    if action == CriticalAction::Logout {
                        state.logout_active = Some(IntentTicket {
                            owner: state.owner,
                            voice: state.voice,
                        });
                    }
                    return action;
                }
                state.changed.clone()
            };
            changed.cancelled().await;
        }
    }

    pub fn take_leave(&self, ticket: IntentTicket) -> Option<IntentTicket> {
        let mut state = self.state();
        if state.owner == u64::MAX
            || ticket.owner != state.owner
            || state.pending != Some(CriticalAction::Leave)
        {
            return None;
        }
        state.pending = None;
        Some(IntentTicket {
            owner: state.owner,
            voice: state.voice,
        })
    }

    pub async fn next_leave(&self, ticket: IntentTicket) -> Option<IntentTicket> {
        loop {
            let changed = {
                let mut state = self.state();
                if state.owner == u64::MAX
                    || ticket.owner != state.owner
                    || state.pending == Some(CriticalAction::Logout)
                {
                    return None;
                }
                if state.pending == Some(CriticalAction::Leave) {
                    state.pending = None;
                    return Some(IntentTicket {
                        owner: state.owner,
                        voice: state.voice,
                    });
                }
                state.changed.clone()
            };
            changed.cancelled().await;
        }
    }

    pub async fn run<T>(
        &self,
        ticket: IntentTicket,
        scope: IntentScope,
        future: impl Future<Output = T>,
    ) -> Option<T> {
        tokio::pin!(future);
        loop {
            let changed = {
                let state = self.state();
                if state.owner == u64::MAX
                    || ticket.owner != state.owner
                    || state.pending == Some(CriticalAction::Logout)
                    || (scope == IntentScope::Voice
                        && (state.voice == u64::MAX
                            || ticket.voice != state.voice
                            || state.pending.is_some()))
                {
                    return None;
                }
                state.changed.clone()
            };
            tokio::select! {
                biased;
                _ = changed.cancelled() => {},
                result = &mut future => return self.is_current(ticket, scope).then_some(result),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tracked_logout_revokes_original_session_but_requires_consumed_exact_terminal_receipt()
    {
        let intents = CriticalIntents::default();
        let original = intents.ticket();
        let token = intents.session_token(original);
        let (ticket, mut receipt) = intents.request_logout_with_reply(original).unwrap();
        assert!(token.is_cancelled());
        assert!(!intents.is_current(original, IntentScope::Session));
        assert!(!intents.complete_logout(ticket, true, true));
        assert!(receipt.borrow_and_update().is_none());
        assert_eq!(intents.next().await, CriticalAction::Logout);
        assert!(!intents.complete_logout(original, true, true));
        assert!(intents.complete_logout(ticket, true, false));
        receipt.changed().await.unwrap();
        assert_eq!(
            *receipt.borrow_and_update(),
            Some(LogoutCompletion {
                ticket,
                session_cleared: true,
                cleanup_complete: false,
            })
        );
        assert!(!intents.complete_logout(ticket, true, true));
    }

    #[tokio::test]
    async fn priority_leave_preserves_logout_receipt_session_identity_without_reticketing_its_observer(
    ) {
        let intents = CriticalIntents::default();
        let (ticket, mut receipt) = intents.request_logout_with_reply(intents.ticket()).unwrap();
        intents.request(CriticalAction::Leave);
        assert_ne!(intents.ticket(), ticket);
        assert_eq!(intents.next().await, CriticalAction::Logout);
        intents.request(CriticalAction::Leave);
        assert!(intents.prepare_logout_completion(intents.ticket()));
        assert!(intents.complete_logout(intents.ticket(), true, true));
        receipt.changed().await.unwrap();
        assert_eq!(receipt.borrow().unwrap().ticket, ticket);
        assert!(intents.is_current(ticket, IntentScope::Session));
        assert_eq!(intents.next().await, CriticalAction::Leave);
    }

    #[tokio::test]
    async fn replacement_logout_closes_old_receipt_and_stale_release_cannot_remove_next_owner_observer(
    ) {
        let intents = CriticalIntents::default();
        let (old, mut receipt) = intents.request_logout_with_reply(intents.ticket()).unwrap();
        assert_eq!(intents.next().await, CriticalAction::Logout);
        intents.request(CriticalAction::Logout);
        let (next, mut current) = intents.request_logout_with_reply(intents.ticket()).unwrap();
        assert!(receipt.changed().await.is_err());
        intents.release_logout_reply(old);
        assert!(!intents.complete_logout(old, true, true));
        assert_eq!(intents.next().await, CriticalAction::Logout);
        assert!(intents.prepare_logout_completion(next));
        assert!(intents.complete_logout(next, true, true));
        current.changed().await.unwrap();
        assert_eq!(current.borrow().unwrap().ticket, next);
    }

    #[test]
    fn tracked_logout_coalesces_pending_but_rejects_foreign_and_exhausted_tickets_before_mutation()
    {
        let intents = CriticalIntents::default();
        let original = intents.ticket();
        let (ticket, _) = intents.request_logout_with_reply(original).unwrap();
        assert!(intents.request_logout_with_reply(original).is_none());
        assert_eq!(intents.request_logout_with_reply(ticket).unwrap().0, ticket);
        assert_eq!(intents.ticket(), ticket);
        for (owner, voice) in [
            (u64::MAX - 1, 0),
            (u64::MAX, 0),
            (0, u64::MAX - 1),
            (0, u64::MAX),
        ] {
            let mut state = intents.state();
            state.pending = None;
            state.owner = owner;
            state.voice = voice;
            drop(state);
            let ticket = intents.ticket();
            assert!(intents.request_logout_with_reply(ticket).is_none());
            assert_eq!(intents.ticket(), ticket);
            assert!(intents.state().pending.is_none());
        }
    }

    #[tokio::test]
    async fn unobserved_logout_can_be_joined_pending_or_active_without_another_logout_or_lost_coalesced_observer(
    ) {
        for active in [false, true] {
            let intents = CriticalIntents::default();
            intents.request(CriticalAction::Logout);
            let ticket = intents.ticket();
            if active {
                assert_eq!(intents.next().await, CriticalAction::Logout);
            }
            let (joined, receipt) = intents.request_logout_with_reply(ticket).unwrap();
            let (same, mut retained) = intents.request_logout_with_reply(ticket).unwrap();
            assert_eq!(joined, ticket);
            assert_eq!(same, ticket);
            assert_eq!(intents.ticket(), ticket);
            intents.release_logout_reply(joined);
            drop(receipt);
            if !active {
                assert_eq!(intents.next().await, CriticalAction::Logout);
            }
            assert!(intents.prepare_logout_completion(ticket));
            assert!(intents.complete_logout(ticket, true, true));
            retained.changed().await.unwrap();
            assert!(retained.borrow().unwrap().session_cleared);
            assert_eq!(intents.ticket(), ticket);
        }
    }

    #[tokio::test]
    async fn tracked_leave_remains_pending_until_consumption_and_accepts_only_one_exact_receipt() {
        let intents = CriticalIntents::default();
        let original = intents.ticket();
        let (ticket, mut receipt) = intents.request_voice_leave_with_reply(original).unwrap();
        assert_ne!(original, ticket);
        assert!(receipt.borrow_and_update().is_none());
        assert!(!intents.complete_voice_leave(ticket, true, true));
        assert!(intents.is_current(original, IntentScope::Session));
        assert!(!intents.is_current(original, IntentScope::Voice));
        assert_eq!(intents.next().await, CriticalAction::Leave);
        assert!(!intents.complete_voice_leave(original, true, true));
        assert!(intents.complete_voice_leave(ticket, true, false));
        receipt.changed().await.unwrap();
        assert_eq!(
            *receipt.borrow_and_update(),
            Some(VoiceLeaveCompletion {
                ticket,
                channel_hint_sent: true,
                stream_hint_sent: false,
            })
        );
        assert!(!intents.complete_voice_leave(ticket, false, true));
    }

    #[tokio::test]
    async fn replacement_leave_and_logout_close_old_receipts_without_revalidating_them() {
        for action in [CriticalAction::Leave, CriticalAction::Logout] {
            let intents = CriticalIntents::default();
            let original = intents.ticket();
            let (ticket, mut receipt) = intents.request_voice_leave_with_reply(original).unwrap();
            assert_eq!(intents.next().await, CriticalAction::Leave);
            intents.request(action);
            assert!(receipt.changed().await.is_err());
            assert!(!intents.complete_voice_leave(ticket, true, true));
            assert_eq!(intents.next().await, action);
            assert!(!intents.complete_voice_leave(ticket, true, true));
            assert!(
                intents.is_current(original, IntentScope::Session)
                    == (action == CriticalAction::Leave)
            );
        }
    }

    #[tokio::test]
    async fn completed_old_receipt_cannot_survive_another_voice_generation() {
        let intents = CriticalIntents::default();
        let (ticket, receipt) = intents
            .request_voice_leave_with_reply(intents.ticket())
            .unwrap();
        assert_eq!(intents.next().await, CriticalAction::Leave);
        assert!(intents.complete_voice_leave(ticket, true, false));
        let (fresh, mut current) = intents.request_voice_leave_with_reply(ticket).unwrap();
        assert!(receipt.borrow().is_some());
        assert!(!intents.is_current(ticket, IntentScope::Voice));
        intents.release_voice_leave_reply(ticket);
        assert!(current.borrow_and_update().is_none());
        assert_eq!(intents.next_leave(ticket).await, Some(fresh));
        assert!(intents.complete_voice_leave(fresh, false, false));
        current.changed().await.unwrap();
        assert_eq!(current.borrow().unwrap().ticket, fresh);
    }

    #[tokio::test]
    async fn abandoned_and_expired_observers_leave_priority_cleanup_and_the_account_intact() {
        let intents = CriticalIntents::default();
        let original = intents.ticket();
        let (ticket, mut receipt) = intents.request_voice_leave_with_reply(original).unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), receipt.changed())
                .await
                .is_err()
        );
        intents.release_voice_leave_reply(ticket);
        assert!(receipt.changed().await.is_err());
        assert!(intents.is_current(original, IntentScope::Session));
        assert_eq!(intents.take_leave(original), Some(ticket));
        assert!(!intents.complete_voice_leave(ticket, true, true));
        let (fresh, receipt) = intents.request_voice_leave_with_reply(ticket).unwrap();
        drop(receipt);
        intents.release_voice_leave_reply(fresh);
        assert_eq!(intents.take_leave(original), Some(fresh));
        assert!(intents.state().leave_reply.is_none());
    }

    #[test]
    fn tracked_leave_rejects_pending_foreign_and_exhausted_tickets_without_mutating_state() {
        let intents = CriticalIntents::default();
        let original = intents.ticket();
        let (ticket, _receipt) = intents.request_voice_leave_with_reply(original).unwrap();
        assert!(intents.request_voice_leave_with_reply(original).is_none());
        assert!(intents.request_voice_leave_with_reply(ticket).is_none());
        assert_eq!(intents.ticket(), ticket);
        for value in [u64::MAX - 1, u64::MAX] {
            intents.state().pending = None;
            intents.state().voice = value;
            let ticket = intents.ticket();
            assert!(intents.request_voice_leave_with_reply(ticket).is_none());
            assert_eq!(intents.ticket(), ticket);
            assert!(intents.state().pending.is_none());
        }
    }

    #[tokio::test]
    async fn correlated_voice_cancellation_never_revokes_the_account_or_a_replacement_voice() {
        let intents = CriticalIntents::default();
        let original = intents.ticket();
        assert!(intents.request_voice_leave(original));
        assert!(intents.is_current(original, IntentScope::Session));
        assert!(!intents.request_voice_leave(original));
        let replacement = intents.ticket();
        assert!(!intents.request_voice_leave(replacement));
        assert_eq!(intents.next().await, CriticalAction::Leave);
        assert!(!intents.request_voice_leave(original));
        assert_eq!(intents.ticket(), replacement);
        assert!(intents.is_current(replacement, IntentScope::Voice));
        assert!(intents.request_voice_leave(replacement));
        assert!(intents.is_current(replacement, IntentScope::Session));
    }

    #[tokio::test]
    async fn correlated_logout_revokes_only_its_original_owner_and_preserves_replacement_intent() {
        let intents = CriticalIntents::default();
        let original = intents.ticket();
        intents.request(CriticalAction::Leave);
        assert!(intents.request_if_current(original, CriticalAction::Logout));
        let replacement = intents.ticket();
        assert!(!intents.request_if_current(original, CriticalAction::Logout));
        assert!(!intents.request_if_current(replacement, CriticalAction::Logout));
        assert_eq!(intents.ticket(), replacement);
        assert_eq!(intents.next().await, CriticalAction::Logout);
        assert!(intents.is_current(replacement, IntentScope::Session));
        assert!(!intents.request_if_current(original, CriticalAction::Logout));
        assert_eq!(intents.ticket(), replacement);
        assert!(intents.request_if_current(replacement, CriticalAction::Logout));
        assert!(!intents.is_current(replacement, IntentScope::Session));
    }

    #[test]
    fn correlated_cancellation_rejects_a_saturated_owner_without_changing_pending_state() {
        let intents = CriticalIntents::default();
        intents.state().owner = u64::MAX;
        let ticket = intents.ticket();
        assert!(!intents.request_if_current(ticket, CriticalAction::Logout));
        assert_eq!(intents.ticket(), ticket);
        assert!(intents.state().pending.is_none());
    }

    #[test]
    fn guarded_commits_preserve_session_on_leave_and_reject_revoked_and_saturated_owners() {
        let intents = CriticalIntents::default();
        let ticket = intents.ticket();
        assert_eq!(
            intents.commit(ticket, IntentScope::Session, || 42),
            Some(42)
        );
        intents.request(CriticalAction::Leave);
        assert_eq!(
            intents.commit(ticket, IntentScope::Session, || 43),
            Some(43)
        );
        assert!(intents
            .commit(ticket, IntentScope::Voice, || panic!(
                "Revoked voice commit ran"
            ))
            .is_none());
        intents.request(CriticalAction::Logout);
        assert!(intents
            .commit(ticket, IntentScope::Session, || panic!(
                "Revoked owner commit ran"
            ))
            .is_none());
        intents.state().owner = u64::MAX;
        assert!(intents
            .commit(intents.ticket(), IntentScope::Session, || panic!(
                "Saturated owner commit ran"
            ))
            .is_none());
    }

    #[test]
    fn guarded_commit_linearizes_with_concurrent_logout_before_new_owner_can_commit() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Barrier;
        let intents = CriticalIntents::default();
        let ticket = intents.ticket();
        let started = Barrier::new(2);
        let request_started = Barrier::new(2);
        let committed = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let request = scope.spawn(|| {
                started.wait();
                request_started.wait();
                intents.request(CriticalAction::Logout);
                assert!(committed.load(Ordering::Acquire));
            });
            assert_eq!(
                intents.commit(ticket, IntentScope::Session, || {
                    started.wait();
                    request_started.wait();
                    committed.store(true, Ordering::Release);
                    42
                }),
                Some(42)
            );
            request.join().unwrap();
        });
        assert!(intents
            .commit(ticket, IntentScope::Session, || panic!(
                "Old owner committed after Logout"
            ))
            .is_none());
    }

    #[tokio::test]
    async fn leave_invalidates_voice_but_preserves_session_and_fresh_user_intent() {
        let intents = CriticalIntents::default();
        let old = intents.ticket();
        intents.request(CriticalAction::Leave);
        assert!(!intents.is_current(old, IntentScope::Voice));
        assert!(intents.is_current(old, IntentScope::Session));
        let fresh = intents.ticket();
        assert!(!intents.is_current(fresh, IntentScope::Voice));
        assert_eq!(intents.next().await, CriticalAction::Leave);
        assert!(intents.is_current(fresh, IntentScope::Voice));
        assert!(!intents.is_current(old, IntentScope::Voice));
    }

    #[tokio::test]
    async fn logout_dominates_leave_and_invalidates_every_old_owner_ticket() {
        let intents = CriticalIntents::default();
        let old = intents.ticket();
        intents.request(CriticalAction::Leave);
        intents.request(CriticalAction::Logout);
        intents.request(CriticalAction::Leave);
        assert_eq!(intents.next().await, CriticalAction::Logout);
        assert!(!intents.is_current(old, IntentScope::Session));
        assert!(!intents.is_current(old, IntentScope::Voice));
        assert!(intents.is_current(intents.ticket(), IntentScope::Session));
    }

    #[tokio::test]
    async fn request_before_waiter_is_not_lost_and_old_ready_result_is_rejected() {
        let intents = CriticalIntents::default();
        let old = intents.ticket();
        intents.request(CriticalAction::Leave);
        assert_eq!(
            intents.run(old, IntentScope::Voice, async { true }).await,
            None
        );
        assert_eq!(intents.next().await, CriticalAction::Leave);
        assert_eq!(
            intents.run(old, IntentScope::Voice, async { true }).await,
            None
        );
    }

    #[tokio::test]
    async fn saturated_generations_never_wrap_and_revalidate_old_work() {
        let intents = CriticalIntents::default();
        let old = intents.ticket();
        intents.state().owner = u64::MAX - 1;
        intents.request(CriticalAction::Logout);
        intents.request(CriticalAction::Logout);
        assert_eq!(intents.next().await, CriticalAction::Logout);
        assert!(!intents.is_current(old, IntentScope::Session));
        assert!(!intents.is_current(intents.ticket(), IntentScope::Session));
    }

    #[tokio::test]
    async fn owner_tokens_cancel_on_logout_only_and_children_do_not_revoke_the_owner() {
        let intents = CriticalIntents::default();
        let old = intents.ticket();
        let child = intents.session_token(old);
        child.cancel();
        let live = intents.session_token(old);
        assert!(!live.is_cancelled());
        intents.request(CriticalAction::Leave);
        assert!(!live.is_cancelled());
        assert_eq!(intents.next().await, CriticalAction::Leave);
        intents.request(CriticalAction::Logout);
        assert!(live.is_cancelled());
        assert!(intents.session_token(old).is_cancelled());
        assert!(intents.session_token(intents.ticket()).is_cancelled());
        assert_eq!(intents.next().await, CriticalAction::Logout);
        assert!(intents.session_token(old).is_cancelled());
        assert!(!intents.session_token(intents.ticket()).is_cancelled());
    }

    #[tokio::test]
    async fn session_leave_dequeue_keeps_owner_work_and_returns_current_voice_generation() {
        let intents = CriticalIntents::default();
        let old = intents.ticket();
        intents.request(CriticalAction::Leave);
        let fresh = intents.next_leave(old).await.unwrap();
        assert!(intents.is_current(old, IntentScope::Session));
        assert!(!intents.is_current(old, IntentScope::Voice));
        assert!(intents.is_current(fresh, IntentScope::Voice));
        assert_eq!(intents.take_leave(old), None);
        intents.request(CriticalAction::Leave);
        assert_eq!(intents.take_leave(old), Some(intents.ticket()));
    }

    #[tokio::test]
    async fn session_leave_waiter_does_not_consume_logout_or_another_owners_leave() {
        let intents = CriticalIntents::default();
        let old = intents.ticket();
        intents.request(CriticalAction::Leave);
        intents.request(CriticalAction::Logout);
        assert_eq!(intents.next_leave(old).await, None);
        assert_eq!(intents.take_leave(old), None);
        assert_eq!(intents.next().await, CriticalAction::Logout);
        intents.request(CriticalAction::Leave);
        assert_eq!(intents.next_leave(old).await, None);
        assert_eq!(intents.take_leave(old), None);
        assert_eq!(intents.next().await, CriticalAction::Leave);
    }
}
