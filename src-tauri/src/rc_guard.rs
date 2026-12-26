#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Inactive,
    Requesting,
    Accepted,
    Ready,
    Releasing,
    Released,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cleanup {
    Pending,
    Restored,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Stale,
    Prerequisite,
    QueueFull,
    Unavailable,
    Cleanup,
}

impl Error {
    pub fn code(self) -> &'static str {
        match self {
            Self::Invalid => "rc-invalid",
            Self::Stale => "rc-stale",
            Self::Prerequisite => "rc-prerequisite",
            Self::QueueFull => "rc-queue-full",
            Self::Unavailable => "rc-unavailable",
            Self::Cleanup => "rc-cleanup-incomplete",
        }
    }
}

pub struct Guard {
    phase: Phase,
    sequence: u32,
    released: bool,
    worker_released: bool,
    surface_joined: bool,
    failed: bool,
}

impl Default for Guard {
    fn default() -> Self {
        Self {
            phase: Phase::Inactive,
            sequence: 0,
            released: false,
            worker_released: false,
            surface_joined: false,
            failed: false,
        }
    }
}

impl Guard {
    pub fn sequence(&mut self, sequence: u32) -> Result<(), Error> {
        if sequence == 0 || sequence <= self.sequence {
            return Err(Error::Stale);
        }
        self.sequence = sequence;
        Ok(())
    }

    pub fn start(&mut self) -> Result<(), Error> {
        if self.phase != Phase::Inactive || self.released || self.failed {
            return Err(Error::Stale);
        }
        self.phase = Phase::Requesting;
        Ok(())
    }

    pub fn acknowledge(&mut self, ready: bool) -> bool {
        if !matches!(self.phase, Phase::Requesting | Phase::Accepted | Phase::Ready)
            || self.released
            || self.failed
        {
            return false;
        }
        self.phase = if ready { Phase::Ready } else { Phase::Accepted };
        true
    }

    pub fn input_allowed(&self, release: bool, host_active: bool) -> bool {
        !self.released
            && !self.failed
            && self.phase == Phase::Ready
            && (release || !host_active)
    }

    pub fn release(&mut self) -> bool {
        if self.released {
            return false;
        }
        self.released = true;
        self.phase = if self.failed { Phase::Failed } else { Phase::Releasing };
        true
    }

    pub fn observe_worker_release(&mut self) {
        if self.released {
            self.worker_released = true;
            self.settle();
        }
    }

    pub fn observe_surface(&mut self, cleanup: Cleanup) {
        if cleanup == Cleanup::Failed {
            self.fail();
        } else if self.released && cleanup == Cleanup::Restored {
            self.surface_joined = true;
            self.settle();
        }
    }

    pub fn fail(&mut self) {
        self.failed = true;
        self.phase = Phase::Failed;
    }

    fn settle(&mut self) {
        if !self.failed && self.released && self.worker_released && self.surface_joined {
            self.phase = Phase::Released;
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn cleanup(&self) -> Cleanup {
        if self.failed {
            Cleanup::Failed
        } else if self.phase == Phase::Released {
            Cleanup::Restored
        } else {
            Cleanup::Pending
        }
    }

    pub fn settled(&self) -> bool {
        self.released && self.worker_released && (self.surface_joined || self.failed)
    }
}

pub fn opaque(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

pub fn safe_key(vk: u16, modifiers: u8) -> bool {
    modifiers & !7 == 0
        && !(modifiers & 6 == 6 && vk == 0x2e)
        && !(modifiers & 3 == 3 && vk == 0x1b)
        && !(modifiers & 4 != 0 && matches!(vk, 0x73 | 0x09))
        && matches!(vk, 0x08 | 0x09 | 0x0d | 0x1b | 0x20..=0x28 | 0x2d | 0x2e |
            0x30..=0x39 | 0x41..=0x5a | 0x10..=0x12 | 0x14 | 0x90 | 0x91 |
            0x60..=0x7a | 0xba..=0xc0 | 0xdb..=0xde)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submission_is_not_ack_and_host_activity_allows_only_held_release() {
        let mut guard = Guard::default();
        guard.start().unwrap();
        assert!(!guard.input_allowed(false, false));
        guard.acknowledge(false);
        assert!(!guard.input_allowed(true, false));
        guard.acknowledge(true);
        assert!(guard.input_allowed(false, false));
        assert!(!guard.input_allowed(false, true));
        assert!(guard.input_allowed(true, true));
    }

    #[test]
    fn stop_reset_release_once_and_wait_for_both_original_worker_and_surface_join() {
        let mut guard = Guard::default();
        guard.start().unwrap();
        assert!(guard.release());
        assert!(!guard.release());
        guard.observe_surface(Cleanup::Restored);
        assert_eq!(guard.phase(), Phase::Releasing);
        guard.observe_worker_release();
        assert_eq!(guard.phase(), Phase::Released);
        assert_eq!(guard.cleanup(), Cleanup::Restored);
        assert!(!guard.acknowledge(true));
        assert_eq!(guard.start(), Err(Error::Stale));
    }

    #[test]
    fn cleanup_failure_is_sticky_even_after_later_restoration_or_ack() {
        for worker_first in [false, true] {
            let mut guard = Guard::default();
            guard.release();
            if worker_first {
                guard.observe_worker_release();
            }
            guard.observe_surface(Cleanup::Failed);
            guard.observe_surface(Cleanup::Restored);
            guard.observe_worker_release();
            assert_eq!(guard.phase(), Phase::Failed);
            assert_eq!(guard.cleanup(), Cleanup::Failed);
            assert!(!guard.acknowledge(true));
            assert!(!guard.input_allowed(true, false));
        }
    }

    #[test]
    fn old_sequences_and_exhaustion_cannot_reenter_the_same_request() {
        let mut guard = Guard::default();
        assert_eq!(guard.sequence(0), Err(Error::Stale));
        guard.sequence(2).unwrap();
        assert_eq!(guard.sequence(1), Err(Error::Stale));
        assert_eq!(guard.sequence(2), Err(Error::Stale));
        guard.sequence(u32::MAX).unwrap();
        assert_eq!(guard.sequence(1), Err(Error::Stale));
    }

    #[test]
    fn opaque_handles_are_not_peer_names_or_numbers_and_key_allowlist_matches_native() {
        assert!(opaque("0123456789abcdef0123456789abcdef"));
        for token in ["peer", "1", "0123456789ABCDEF0123456789abcdef", "../profile"] {
            assert!(!opaque(token));
        }
        for (vk, modifiers) in [(0x5b, 0), (0x7b, 0), (0x2e, 6), (0x1b, 3), (0x73, 4), (0x09, 4), (0x41, 8)] {
            assert!(!safe_key(vk, modifiers));
        }
        for vk in [0x08, 0x41, 0x7a, 0x90, 0xde] {
            assert!(safe_key(vk, 0));
        }
    }
}
