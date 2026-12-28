use core::ffi::c_void;
use core::mem::size_of;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, AvSetMmThreadPriority,
    CreateWaitableTimerExW, GetCurrentThread, SetThreadInformation, SetWaitableTimer,
    ThreadPowerThrottling, WaitForSingleObject, AVRT_PRIORITY_CRITICAL,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE, THREAD_POWER_THROTTLING_CURRENT_VERSION,
    THREAD_POWER_THROTTLING_EXECUTION_SPEED, THREAD_POWER_THROTTLING_STATE,
};

const TIMER_ALL_ACCESS_MASK: u32 = 0x001F_0003;

#[link(name = "winmm")]
unsafe extern "system" {
    fn timeBeginPeriod(uperiod: u32) -> u32;
    fn timeEndPeriod(uperiod: u32) -> u32;
}

pub fn disable_thread_power_throttling() {
    let state = THREAD_POWER_THROTTLING_STATE {
        Version: THREAD_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: THREAD_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    unsafe {
        let _ = SetThreadInformation(
            GetCurrentThread(),
            ThreadPowerThrottling,
            (&raw const state).cast::<c_void>(),
            size_of::<THREAD_POWER_THROTTLING_STATE>() as u32,
        );
    }
}

pub struct MmcssGuard {
    handle: HANDLE,
}

impl MmcssGuard {
    pub fn pro_audio() -> Option<Self> {
        disable_thread_power_throttling();
        let mut task_index = 0u32;
        let handle = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut task_index) }.ok()?;
        let _ = unsafe { AvSetMmThreadPriority(handle, AVRT_PRIORITY_CRITICAL) };
        Some(Self { handle })
    }
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        let _ = unsafe { AvRevertMmThreadCharacteristics(self.handle) };
    }
}

pub struct TimerResolutionGuard {
    period_ms: u32,
}

impl TimerResolutionGuard {
    pub fn acquire_1ms() -> Option<Self> {
        let res = unsafe { timeBeginPeriod(1) };
        (res == 0).then_some(Self { period_ms: 1 })
    }
}

impl Drop for TimerResolutionGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = timeEndPeriod(self.period_ms);
        }
    }
}

pub struct HighResWaitableTimer {
    handle: HANDLE,
}

impl HighResWaitableTimer {
    pub fn new() -> Option<Self> {
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS_MASK,
            )
        }
        .ok()?;
        Some(Self { handle })
    }

    pub fn wait_us(&self, micros: u32) {
        if micros == 0 {
            return;
        }
        let due_100ns = -(i64::from(micros) * 10);
        unsafe {
            if SetWaitableTimer(self.handle, &due_100ns, 0, None, None, false).is_ok() {
                let _ = WaitForSingleObject(self.handle, INFINITE);
            }
        }
    }

    pub fn wait_us_precise(&self, micros: u32, spin_tail_us: u32) {
        if micros == 0 {
            return;
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_micros(u64::from(micros));
        if micros > spin_tail_us {
            self.wait_us(micros - spin_tail_us);
        }
        while std::time::Instant::now() < deadline {
            std::hint::spin_loop();
        }
    }
}

impl Drop for HighResWaitableTimer {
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
    fn pro_audio_guard_acquires_and_drops_cleanly() {
        let guard = MmcssGuard::pro_audio();
        let timer_res = TimerResolutionGuard::acquire_1ms();
        let timer = HighResWaitableTimer::new();
        if let Some(t) = &timer {
            t.wait_us(500);
            t.wait_us_precise(1_200, 300);
        }
        drop(timer);
        drop(timer_res);
        drop(guard);
    }
}
