use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE, TIMER_ALL_ACCESS,
};

pub struct HighResTimer {
    handle: HANDLE,
}

impl HighResTimer {
    pub fn new() -> Option<Self> {
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .ok()?;
        Some(Self { handle })
    }

    pub fn wait(&self, duration: Duration) {
        if duration.is_zero() {
            return;
        }
        let ticks = (duration.as_nanos() / 100).max(1).min(i64::MAX as u128) as i64;
        let due = -ticks;
        if unsafe { SetWaitableTimer(self.handle, &due, 0, None, None, false) }.is_ok() {
            unsafe {
                WaitForSingleObject(self.handle, INFINITE);
            }
        } else {
            std::thread::park_timeout(duration);
        }
    }
}

impl Drop for HighResTimer {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_res_timer_waits_promptly_without_hanging() {
        let timer = HighResTimer::new().expect("high resolution timer must initialize");
        timer.wait(Duration::ZERO);
        let started = std::time::Instant::now();
        timer.wait(Duration::from_millis(5));
        assert!(started.elapsed() < Duration::from_millis(100));
    }
}
