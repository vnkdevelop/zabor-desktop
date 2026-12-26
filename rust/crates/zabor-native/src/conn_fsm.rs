use std::time::{Duration, Instant};
use zeroize::Zeroizing;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnState {
    Disconnected,
    Connecting,
    Resuming,
    Connected,
    BlipGrace,
    Reconnecting,
    SessionExpired,
}

impl ConnState {
    pub fn code(self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::Connecting => "connecting",
            Self::Resuming => "resuming",
            Self::Connected => "connected",
            Self::BlipGrace => "blip_grace",
            Self::Reconnecting => "reconnecting",
            Self::SessionExpired => "session_expired",
        }
    }
}

#[derive(Clone)]
pub struct VoiceSessionTicket {
    pub voice_session_id: String,
    pub resume_token: Zeroizing<String>,
    pub epoch: u64,
    pub blip_grace_ms: u64,
    pub lease_ms: u64,
}

impl VoiceSessionTicket {
    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        let session_id = value.get("voiceSessionId")?.as_str()?.trim();
        let token = value.get("resumeToken")?.as_str()?.trim();
        if session_id.is_empty()
            || session_id.len() > 128
            || token.is_empty()
            || token.len() > 256
        {
            return None;
        }
        let epoch = value.get("epoch").and_then(|v| v.as_u64()).unwrap_or(1);
        let blip_grace_ms = value
            .get("blipGraceMs")
            .and_then(|v| v.as_u64())
            .unwrap_or(5_000)
            .clamp(1_000, 15_000);
        let lease_ms = value
            .get("leaseMs")
            .and_then(|v| v.as_u64())
            .unwrap_or(25_000)
            .max(blip_grace_ms)
            .min(60_000);
        Some(Self {
            voice_session_id: session_id.to_owned(),
            resume_token: Zeroizing::new(token.to_owned()),
            epoch,
            blip_grace_ms,
            lease_ms,
        })
    }
}

pub struct ConnFsm {
    state: ConnState,
    ticket: Option<VoiceSessionTicket>,
    disconnected_at: Option<Instant>,
    blip_grace: Duration,
    lease: Duration,
    attempt: u32,
}

impl Default for ConnFsm {
    fn default() -> Self {
        Self {
            state: ConnState::Disconnected,
            ticket: None,
            disconnected_at: None,
            blip_grace: Duration::from_secs(5),
            lease: Duration::from_secs(25),
            attempt: 0,
        }
    }
}

impl ConnFsm {
    pub fn state(&self) -> ConnState {
        self.state
    }

    pub fn on_connecting(&mut self) -> ConnState {
        if self.ticket.is_some()
            && matches!(self.state, ConnState::BlipGrace | ConnState::Reconnecting)
        {
            self.state = ConnState::Resuming;
        } else {
            self.state = ConnState::Connecting;
        }
        self.state
    }

    pub fn on_voice_session_issued(&mut self, ticket: VoiceSessionTicket) {
        self.blip_grace = Duration::from_millis(ticket.blip_grace_ms);
        self.lease = Duration::from_millis(ticket.lease_ms);
        self.ticket = Some(ticket);
    }

    pub fn on_connected(&mut self, _now: Instant) -> ConnState {
        self.state = ConnState::Connected;
        self.disconnected_at = None;
        self.attempt = 0;
        self.state
    }

    pub fn on_transport_dropped(&mut self, has_active_session: bool, now: Instant) -> ConnState {
        if has_active_session && self.ticket.is_some() {
            self.disconnected_at.get_or_insert(now);
            self.state = ConnState::BlipGrace;
        } else {
            self.disconnected_at = None;
            self.state = ConnState::Disconnected;
        }
        self.state
    }

    pub fn poll_grace(&mut self, now: Instant) -> ConnState {
        let Some(since) = self.disconnected_at else {
            return self.state;
        };
        let elapsed = now.saturating_duration_since(since);
        if elapsed >= self.lease {
            self.state = ConnState::SessionExpired;
            self.ticket = None;
            self.disconnected_at = None;
        } else if elapsed >= self.blip_grace && self.state == ConnState::BlipGrace {
            self.state = ConnState::Reconnecting;
        }
        self.state
    }

    pub fn should_show_reconnecting_ui(&self) -> bool {
        self.state == ConnState::Reconnecting
    }

    pub fn should_drop_to_loading_screen(&self) -> bool {
        self.state == ConnState::SessionExpired
    }

    pub fn next_backoff(&mut self, seed: u64) -> Duration {
        const STEPS_MS: [u64; 5] = [200, 500, 1_000, 2_000, 4_000];
        let index = (self.attempt as usize).min(STEPS_MS.len() - 1);
        self.attempt = self.attempt.saturating_add(1);
        Duration::from_millis(STEPS_MS[index] + (seed % 150))
    }

    pub fn take_resume_ticket(&self, now: Instant) -> Option<(&str, &str)> {
        let ticket = self.ticket.as_ref()?;
        if let Some(since) = self.disconnected_at {
            if now.saturating_duration_since(since) >= self.lease {
                return None;
            }
        }
        Some((ticket.voice_session_id.as_str(), ticket.resume_token.as_str()))
    }

    pub fn on_resumed(&mut self, next_resume_token: String, epoch: u64) {
        if let Some(ticket) = self.ticket.as_mut() {
            ticket.resume_token = Zeroizing::new(next_resume_token);
            ticket.epoch = epoch;
        }
        self.state = ConnState::Connected;
        self.disconnected_at = None;
        self.attempt = 0;
    }

    pub fn on_session_expired(&mut self) {
        self.ticket = None;
        self.disconnected_at = None;
        self.state = ConnState::SessionExpired;
    }

    pub fn on_force_logout(&mut self) {
        self.ticket = None;
        self.disconnected_at = None;
        self.attempt = 0;
        self.state = ConnState::Disconnected;
    }

    pub fn has_ticket(&self) -> bool {
        self.ticket.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ticket() -> VoiceSessionTicket {
        VoiceSessionTicket {
            voice_session_id: "sess-1".into(),
            resume_token: Zeroizing::new("tok-1".into()),
            epoch: 1,
            blip_grace_ms: 5_000,
            lease_ms: 25_000,
        }
    }

    #[test]
    fn blip_grace_hides_reconnecting_ui_until_5s_and_expires_at_25s() {
        let start = Instant::now();
        let mut fsm = ConnFsm::default();
        fsm.on_voice_session_issued(sample_ticket());
        fsm.on_connected(start);
        assert_eq!(fsm.on_transport_dropped(true, start), ConnState::BlipGrace);
        assert!(!fsm.should_show_reconnecting_ui());
        assert!(!fsm.should_drop_to_loading_screen());
        assert_eq!(
            fsm.poll_grace(start + Duration::from_secs(4)),
            ConnState::BlipGrace
        );
        assert!(!fsm.should_show_reconnecting_ui());
        assert_eq!(
            fsm.poll_grace(start + Duration::from_secs(5)),
            ConnState::Reconnecting
        );
        assert!(fsm.should_show_reconnecting_ui());
        assert!(!fsm.should_drop_to_loading_screen());
        assert_eq!(
            fsm.poll_grace(start + Duration::from_secs(25)),
            ConnState::SessionExpired
        );
        assert!(fsm.should_drop_to_loading_screen());
        assert!(!fsm.has_ticket());
        assert!(fsm.take_resume_ticket(start + Duration::from_secs(25)).is_none());
    }

    #[test]
    fn resume_rotates_token_and_force_logout_clears_ticket() {
        let now = Instant::now();
        let mut fsm = ConnFsm::default();
        fsm.on_voice_session_issued(sample_ticket());
        fsm.on_connected(now);
        fsm.on_transport_dropped(true, now);
        assert_eq!(fsm.on_connecting(), ConnState::Resuming);
        assert_eq!(fsm.take_resume_ticket(now), Some(("sess-1", "tok-1")));
        fsm.on_resumed("tok-2".into(), 2);
        assert_eq!(fsm.state(), ConnState::Connected);
        assert_eq!(fsm.take_resume_ticket(now), Some(("sess-1", "tok-2")));
        fsm.on_force_logout();
        assert_eq!(fsm.state(), ConnState::Disconnected);
        assert!(!fsm.has_ticket());
    }

    #[test]
    fn backoff_follows_bounded_jittered_schedule() {
        let mut fsm = ConnFsm::default();
        assert_eq!(fsm.next_backoff(10), Duration::from_millis(210));
        assert_eq!(fsm.next_backoff(20), Duration::from_millis(520));
        assert_eq!(fsm.next_backoff(30), Duration::from_millis(1_030));
        assert_eq!(fsm.next_backoff(40), Duration::from_millis(2_040));
        assert_eq!(fsm.next_backoff(50), Duration::from_millis(4_050));
        assert_eq!(fsm.next_backoff(150), Duration::from_millis(4_000));
    }
}
