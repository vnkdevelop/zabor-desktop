use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

pub const MAX_ICE_BATCH: usize = 64;

#[derive(Default)]
pub struct IceBatcher {
    queues: BTreeMap<String, VecDeque<String>>,
}

impl IceBatcher {
    pub fn push(&mut self, peer: impl Into<String>, candidate: String) {
        if candidate.is_empty() {
            return;
        }
        let queue = self.queues.entry(peer.into()).or_default();
        if queue.len() >= MAX_ICE_BATCH {
            queue.pop_front();
        }
        queue.push_back(candidate);
    }

    pub fn drain_peer(&mut self, peer: &str) -> Vec<String> {
        self.queues
            .remove(peer)
            .map(|queue| queue.into_iter().collect())
            .unwrap_or_default()
    }

    pub fn drain_all(&mut self) -> Vec<(String, Vec<String>)> {
        let queues = std::mem::take(&mut self.queues);
        queues
            .into_iter()
            .filter_map(|(peer, queue)| {
                if queue.is_empty() {
                    None
                } else {
                    Some((peer, queue.into_iter().collect()))
                }
            })
            .collect()
    }

    pub fn clear_peer(&mut self, peer: &str) {
        self.queues.remove(peer);
    }

    pub fn clear_all(&mut self) {
        self.queues.clear();
    }
}

#[derive(Default)]
pub struct GraceVoiceGuard {
    blip_started_at: Option<Instant>,
    blip_window: Duration,
}

impl GraceVoiceGuard {
    pub fn enter_blip(&mut self, now: Instant, blip_window: Duration) {
        self.blip_started_at.get_or_insert(now);
        self.blip_window = blip_window;
    }

    pub fn mark_resumed(&mut self) {
        self.blip_started_at = None;
    }

    pub fn needs_ice_restart(&self, now: Instant, candidate_pair_failed: bool) -> bool {
        if candidate_pair_failed {
            return true;
        }
        match self.blip_started_at {
            Some(started) => now.saturating_duration_since(started) >= self.blip_window,
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ice_batcher_is_bounded_per_peer_and_drains_in_order() {
        let mut batcher = IceBatcher::default();
        for index in 0..70 {
            batcher.push("peer-a", format!("cand-{index}"));
        }
        let drained = batcher.drain_peer("peer-a");
        assert_eq!(drained.len(), MAX_ICE_BATCH);
        assert_eq!(drained.first().map(String::as_str), Some("cand-6"));
        assert_eq!(drained.last().map(String::as_str), Some("cand-69"));
        assert!(batcher.drain_peer("peer-a").is_empty());
    }

    #[test]
    fn grace_voice_guard_avoids_ice_restart_during_healthy_blip() {
        let now = Instant::now();
        let mut guard = GraceVoiceGuard::default();
        guard.enter_blip(now, Duration::from_secs(5));
        assert!(!guard.needs_ice_restart(now + Duration::from_secs(3), false));
        assert!(guard.needs_ice_restart(now + Duration::from_secs(3), true));
        assert!(guard.needs_ice_restart(now + Duration::from_secs(5), false));
        guard.mark_resumed();
        assert!(!guard.needs_ice_restart(now + Duration::from_secs(30), false));
    }
}
