use std::ffi::c_void;

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct SystemTime {
    pub year: u16,
    pub month: u16,
    pub weekday: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub millis: u16,
}

#[repr(C)]
pub struct TimeZone {
    pub bias: i32,
    pub standard_name: [u16; 32],
    pub standard_date: SystemTime,
    pub standard_bias: i32,
    pub daylight_name: [u16; 32],
    pub daylight_date: SystemTime,
    pub daylight_bias: i32,
    pub key_name: [u16; 128],
    pub dynamic_disabled: u8,
}

pub struct LocalInstant {
    pub epoch_ms: i64,
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub local_midnight_ms: i64,
}

const EPOCH: i64 = 116_444_736_000_000_000;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SystemTimeToFileTime(time: *const SystemTime, file: *mut u64) -> i32;
    fn FileTimeToSystemTime(file: *const u64, time: *mut SystemTime) -> i32;
    fn SystemTimeToTzSpecificLocalTimeEx(
        zone: *const c_void,
        utc: *const SystemTime,
        local: *mut SystemTime,
    ) -> i32;
    fn TzSpecificLocalTimeToSystemTimeEx(
        zone: *const c_void,
        local: *const SystemTime,
        utc: *mut SystemTime,
    ) -> i32;
}

fn zone_pointer(zone: Option<&TimeZone>) -> *const c_void {
    zone.map_or(std::ptr::null(), |zone| std::ptr::from_ref(zone).cast())
}

pub fn utc_epoch(time: &SystemTime) -> Option<i64> {
    let mut file = 0_u64;
    if unsafe { SystemTimeToFileTime(time, &mut file) } == 0 {
        return None;
    }
    i64::try_from(file)
        .ok()?
        .checked_sub(EPOCH)
        .map(|value| value / 10_000)
}

pub fn local_epoch(time: &SystemTime) -> Option<i64> {
    local_epoch_in(time, None)
}

fn local_epoch_in(time: &SystemTime, zone: Option<&TimeZone>) -> Option<i64> {
    let mut utc = SystemTime::default();
    if unsafe { TzSpecificLocalTimeToSystemTimeEx(zone_pointer(zone), time, &mut utc) } == 0 {
        return None;
    }
    utc_epoch(&utc)
}

pub fn resolve(epoch_ms: i64) -> Option<LocalInstant> {
    resolve_in(epoch_ms, None)
}

pub fn resolve_in(epoch_ms: i64, zone: Option<&TimeZone>) -> Option<LocalInstant> {
    if !(-11_644_473_600_000..=253_402_300_799_999).contains(&epoch_ms) {
        return None;
    }
    let file = u64::try_from(epoch_ms.checked_mul(10_000)?.checked_add(EPOCH)?).ok()?;
    let mut utc = SystemTime::default();
    let mut local = SystemTime::default();
    if unsafe { FileTimeToSystemTime(&file, &mut utc) } == 0
        || unsafe { SystemTimeToTzSpecificLocalTimeEx(zone_pointer(zone), &utc, &mut local) } == 0
        || !(1601..=9999).contains(&local.year)
    {
        return None;
    }
    let midnight = SystemTime {
        hour: 0,
        minute: 0,
        second: 0,
        millis: 0,
        ..local
    };
    Some(LocalInstant {
        epoch_ms,
        year: i32::from(local.year),
        month: local.month as u8,
        day: local.day as u8,
        local_midnight_ms: local_epoch_in(&midnight, zone)?,
    })
}

pub fn local_utc_offset_minutes() -> Option<i32> {
    let now_ms = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_millis(),
    )
    .ok()?;
    let file = u64::try_from(now_ms.checked_mul(10_000)?.checked_add(EPOCH)?).ok()?;
    let mut utc = SystemTime::default();
    let mut local = SystemTime::default();
    if unsafe { FileTimeToSystemTime(&file, &mut utc) } == 0
        || unsafe { SystemTimeToTzSpecificLocalTimeEx(std::ptr::null(), &utc, &mut local) } == 0
    {
        return None;
    }
    let local_as_utc = utc_epoch(&local)?;
    let utc_ms = utc_epoch(&utc)?;
    let offset = (local_as_utc - utc_ms) / 60_000;
    i32::try_from(offset).ok().filter(|v| (-720..=840).contains(v))
}
