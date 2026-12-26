use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PingStatus {
    Online,
    Reconnecting,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PingSnapshot {
    pub ping: i32,
    pub control_ms: Option<u32>,
    pub media_ms: Option<u32>,
    pub jitter_ms: u32,
    pub loss_pct: u8,
    pub missed: u32,
    pub status: PingStatus,
}

impl Default for PingSnapshot {
    fn default() -> Self {
        Self {
            ping: -1,
            control_ms: None,
            media_ms: None,
            jitter_ms: 0,
            loss_pct: 0,
            missed: 0,
            status: PingStatus::Offline,
        }
    }
}

const LOSS_WINDOW: usize = 5;
const MEDIAN_WINDOW: usize = 3;

#[derive(Default)]
pub struct PingProbe {
    control_samples: VecDeque<Option<u32>>,
    missed: u32,
    control_ms: Option<u32>,
    control_jitter_ms: u32,
    control_loss_pct: u8,
    media_ms: Option<u32>,
    media_jitter_ms: u32,
    media_loss_pct: u8,
    status: PingStatus,
}

impl PingProbe {
    pub fn record_control(&mut self, sample: Option<u32>) -> PingSnapshot {
        self.control_samples.push_back(sample.map(|v| v.min(60_000)));
        while self.control_samples.len() > LOSS_WINDOW {
            self.control_samples.pop_front();
        }
        if sample.is_none() {
            self.missed = self.missed.saturating_add(1);
        } else {
            self.missed = 0;
        }
        let answered: Vec<u32> = self.control_samples.iter().copied().flatten().collect();
        self.control_loss_pct = if self.control_samples.is_empty() {
            0
        } else {
            let lost = self.control_samples.len().saturating_sub(answered.len());
            ((lost * 100) / self.control_samples.len()).min(100) as u8
        };
        if self.missed >= 2 || answered.is_empty() {
            self.control_ms = None;
            self.control_jitter_ms = 0;
            self.status = if self.missed >= 2 {
                PingStatus::Reconnecting
            } else {
                PingStatus::Offline
            };
        } else {
            let tail_start = answered.len().saturating_sub(MEDIAN_WINDOW);
            let mut recent = answered[tail_start..].to_vec();
            recent.sort_unstable();
            let median = recent[recent.len() / 2];
            let jitter = recent
                .iter()
                .map(|value| value.abs_diff(median))
                .sum::<u32>()
                / recent.len() as u32;
            self.control_ms = Some(median);
            self.control_jitter_ms = jitter;
            self.status = PingStatus::Online;
        }
        self.snapshot(false)
    }

    pub fn record_media(&mut self, rtt_ms: Option<u32>, loss_pct: u8, jitter_ms: u32) -> PingSnapshot {
        self.media_ms = rtt_ms.map(|v| v.min(60_000));
        self.media_loss_pct = loss_pct.min(100);
        self.media_jitter_ms = jitter_ms;
        if self.media_ms.is_some() && self.status == PingStatus::Offline {
            self.status = PingStatus::Online;
        }
        self.snapshot(true)
    }

    pub fn reset_on_disconnect(&mut self) -> PingSnapshot {
        self.control_samples.clear();
        self.missed = 0;
        self.control_ms = None;
        self.control_jitter_ms = 0;
        self.control_loss_pct = 0;
        self.media_ms = None;
        self.media_jitter_ms = 0;
        self.media_loss_pct = 0;
        self.status = PingStatus::Reconnecting;
        self.snapshot(false)
    }

    pub fn effective_ping(&self, in_voice: bool) -> i32 {
        if self.status != PingStatus::Online {
            return -1;
        }
        if in_voice {
            if let Some(media) = self.media_ms {
                return media as i32;
            }
        }
        self.control_ms.map_or(-1, |v| v as i32)
    }

    pub fn snapshot(&self, in_voice: bool) -> PingSnapshot {
        let ping = self.effective_ping(in_voice);
        let (jitter_ms, loss_pct) = if in_voice && self.media_ms.is_some() {
            (self.media_jitter_ms, self.media_loss_pct)
        } else {
            (self.control_jitter_ms, self.control_loss_pct)
        };
        PingSnapshot {
            ping,
            control_ms: self.control_ms,
            media_ms: self.media_ms,
            jitter_ms,
            loss_pct,
            missed: self.missed,
            status: self.status,
        }
    }
}

impl Default for PingStatus {
    fn default() -> Self {
        Self::Offline
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disconnect_resets_stale_ping_immediately() {
        let mut probe = PingProbe::default();
        assert_eq!(probe.record_control(Some(44)).ping, 44);
        assert_eq!(probe.record_media(Some(28), 0, 2).ping, 28);
        let reset = probe.reset_on_disconnect();
        assert_eq!(reset.ping, -1);
        assert_eq!(reset.status, PingStatus::Reconnecting);
        assert_eq!(reset.control_ms, None);
        assert_eq!(reset.media_ms, None);
    }

    #[test]
    fn median_uses_last_three_answered_samples() {
        let mut probe = PingProbe::default();
        assert_eq!(probe.record_control(Some(40)).ping, 40);
        assert_eq!(probe.record_control(Some(42)).ping, 42);
        assert_eq!(probe.record_control(Some(44)).ping, 42);
        assert_eq!(probe.record_control(Some(200)).ping, 44);
        assert_eq!(probe.record_control(Some(210)).ping, 200);
        assert_eq!(probe.record_control(None).loss_pct, 20);
        assert_eq!(probe.record_control(None).ping, -1);
    }

    #[test]
    fn media_and_control_metrics_stay_separate() {
        let mut probe = PingProbe::default();
        let control = probe.record_control(Some(80));
        assert_eq!(control.ping, 80);
        let media = probe.record_media(Some(22), 3, 4);
        assert_eq!(media.ping, 22);
        assert_eq!(media.control_ms, Some(80));
        assert_eq!(media.media_ms, Some(22));
        assert_eq!(media.loss_pct, 3);
        assert_eq!(media.jitter_ms, 4);
    }
}
