use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_BROKER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_PLUGIN_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE,
    COREWEBVIEW2_PROCESS_FAILED_KIND_SANDBOX_HELPER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_REASON, COREWEBVIEW2_PROCESS_FAILED_REASON_CRASHED,
    COREWEBVIEW2_PROCESS_FAILED_REASON_LAUNCH_FAILED,
    COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY,
    COREWEBVIEW2_PROCESS_FAILED_REASON_PROFILE_DELETED,
    COREWEBVIEW2_PROCESS_FAILED_REASON_TERMINATED, COREWEBVIEW2_PROCESS_FAILED_REASON_UNEXPECTED,
    COREWEBVIEW2_PROCESS_FAILED_REASON_UNRESPONSIVE, ICoreWebView2Controller,
    ICoreWebView2ProcessFailedEventArgs2,
};
use webview2_com::ProcessFailedEventHandler;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, FILETIME, GENERIC_WRITE, HMODULE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, WriteFile, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ,
};
use windows::Win32::System::Diagnostics::Debug::{SetUnhandledExceptionFilter, EXCEPTION_POINTERS};
use windows::Win32::System::LibraryLoader::{
    GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::System::Threading::GetCurrentThreadId;

const MAX_CRASH_PATH_UNITS: usize = 512;
const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
const WINDOWS_TO_UNIX_EPOCH_100NS: u64 = 116_444_736_000_000_000;

static PATH_READY: AtomicBool = AtomicBool::new(false);
static HANDLER_FIRED: AtomicBool = AtomicBool::new(false);
static mut CRASH_PATH_UTF16: [u16; MAX_CRASH_PATH_UNITS] = [0; MAX_CRASH_PATH_UNITS];

struct StackWriter {
    buf: [u8; 512],
    len: usize,
}

impl StackWriter {
    fn new() -> Self {
        Self {
            buf: [0; 512],
            len: 0,
        }
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        let avail = self.buf.len().saturating_sub(self.len);
        let take = bytes.len().min(avail);
        self.buf[self.len..self.len + take].copy_from_slice(&bytes[..take]);
        self.len += take;
    }

    fn push_str(&mut self, s: &str) {
        self.push_bytes(s.as_bytes());
    }

    fn push_u64_dec(&mut self, mut value: u64) {
        let mut digits = [0u8; 20];
        let mut count = 0usize;
        if value == 0 {
            self.push_bytes(b"0");
            return;
        }
        while value > 0 && count < digits.len() {
            digits[count] = b'0' + (value % 10) as u8;
            value /= 10;
            count += 1;
        }
        while count > 0 {
            count -= 1;
            self.push_bytes(&[digits[count]]);
        }
    }

    fn push_u64_hex(&mut self, value: u64, min_digits: usize) {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let mut nibbles = [0u8; 16];
        let mut count = 0usize;
        let mut v = value;
        while v > 0 || count < min_digits {
            if count >= nibbles.len() {
                break;
            }
            nibbles[count] = HEX[(v & 0xF) as usize];
            v >>= 4;
            count += 1;
        }
        while count > 0 {
            count -= 1;
            self.push_bytes(&[nibbles[count]]);
        }
    }

    fn push_ascii_lossy_utf16(&mut self, units: &[u16]) {
        for &unit in units {
            if unit == 0 {
                break;
            }
            if (0x20..=0x7E).contains(&unit) {
                self.push_bytes(&[unit as u8]);
            } else {
                self.push_bytes(b"_");
            }
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

fn exception_code_name(code: u32) -> &'static str {
    match code {
        0xC000_0005 => "ACCESS_VIOLATION",
        0xC000_0006 => "IN_PAGE_ERROR",
        0xC000_001D => "ILLEGAL_INSTRUCTION",
        0xC000_008C => "ARRAY_BOUNDS_EXCEEDED",
        0xC000_008D => "FLT_DENORMAL_OPERAND",
        0xC000_008E => "FLT_DIVIDE_BY_ZERO",
        0xC000_0094 => "INT_DIVIDE_BY_ZERO",
        0xC000_0095 => "INT_OVERFLOW",
        0xC000_0096 => "PRIV_INSTRUCTION",
        0xC000_00FD => "STACK_OVERFLOW",
        0xC000_0374 => "HEAP_CORRUPTION",
        0xC000_0409 => "STACK_BUFFER_OVERRUN",
        0x4000_0015 => "FATAL_APP_EXIT",
        0xE06D_7363 => "CPP_EXCEPTION",
        _ => "UNKNOWN_EXCEPTION",
    }
}

fn extract_basename_utf16(path: &[u16]) -> &[u16] {
    let mut last_sep = None;
    for (idx, &ch) in path.iter().enumerate() {
        if ch == 0 {
            break;
        }
        if ch == b'\\' as u16 || ch == b'/' as u16 {
            last_sep = Some(idx);
        }
    }
    let start = last_sep.map_or(0, |idx| idx + 1);
    let end = path.iter().position(|&ch| ch == 0).unwrap_or(path.len());
    if start <= end {
        &path[start..end]
    } else {
        &[]
    }
}

fn current_unix_ms() -> u64 {
    let ft: FILETIME = unsafe { GetSystemTimeAsFileTime() };
    let ticks = (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
    ticks.saturating_sub(WINDOWS_TO_UNIX_EPOCH_100NS) / 10_000
}

unsafe extern "system" fn unhandled_exception_filter(info: *const EXCEPTION_POINTERS) -> i32 {
    if !PATH_READY.load(Ordering::Acquire) || HANDLER_FIRED.swap(true, Ordering::SeqCst) {
        return EXCEPTION_CONTINUE_SEARCH;
    }

    let mut writer = StackWriter::new();
    writer.push_str("ts_ms=");
    writer.push_u64_dec(current_unix_ms());

    if !info.is_null() {
        let record_ptr = unsafe { (*info).ExceptionRecord };
        if !record_ptr.is_null() {
            let record = unsafe { &*record_ptr };
            let code = record.ExceptionCode.0 as u32;
            let addr = record.ExceptionAddress as usize as u64;
            writer.push_str(" code=0x");
            writer.push_u64_hex(u64::from(code), 8);
            writer.push_str(" name=");
            writer.push_str(exception_code_name(code));
            if (code == 0xC000_0005 || code == 0xC000_0006) && record.NumberParameters >= 1 {
                let op = match record.ExceptionInformation[0] {
                    0 => "read",
                    1 => "write",
                    8 => "exec",
                    _ => "other",
                };
                writer.push_str(" op=");
                writer.push_str(op);
            }
            let mut module = HMODULE::default();
            let got_module = unsafe {
                GetModuleHandleExW(
                    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                        | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                    PCWSTR(record.ExceptionAddress as *const u16),
                    &mut module,
                )
            }
            .is_ok();
            if got_module && !module.0.is_null() {
                let mut mod_path = [0u16; 260];
                let len = unsafe { GetModuleFileNameW(Some(module), &mut mod_path) } as usize;
                let base_name = extract_basename_utf16(&mod_path[..len.min(mod_path.len())]);
                let base_addr = module.0 as usize as u64;
                let rva = addr.saturating_sub(base_addr);
                writer.push_str(" mod=");
                writer.push_ascii_lossy_utf16(base_name);
                writer.push_str("+0x");
                writer.push_u64_hex(rva, 1);
            } else {
                writer.push_str(" addr=0x");
                writer.push_u64_hex(addr, 1);
            }
        }
    }

    writer.push_str(" tid=");
    writer.push_u64_dec(u64::from(unsafe { GetCurrentThreadId() }));
    writer.push_bytes(b"\n");

    let path_ptr = std::ptr::addr_of!(CRASH_PATH_UTF16) as *const u16;
    if let Ok(handle) = unsafe {
        CreateFileW(
            PCWSTR(path_ptr),
            GENERIC_WRITE.0,
            FILE_SHARE_READ,
            None,
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    } {
        if handle != INVALID_HANDLE_VALUE {
            let mut written = 0u32;
            let _ = unsafe { WriteFile(handle, Some(writer.as_bytes()), Some(&mut written), None) };
            let _ = unsafe { FlushFileBuffers(handle) };
            let _ = unsafe { CloseHandle(handle) };
        }
    }

    EXCEPTION_CONTINUE_SEARCH
}

pub fn install_unhandled_exception_filter(crash_file: &Path) -> bool {
    if PATH_READY.load(Ordering::Acquire) {
        return true;
    }
    let wide: Vec<u16> = OsStr::new(crash_file)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    if wide.len() > MAX_CRASH_PATH_UNITS {
        return false;
    }
    unsafe {
        let dst = std::ptr::addr_of_mut!(CRASH_PATH_UTF16) as *mut u16;
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
    }
    PATH_READY.store(true, Ordering::Release);
    unsafe {
        SetUnhandledExceptionFilter(Some(unhandled_exception_filter));
    }
    true
}

fn process_failed_kind_name(kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> &'static str {
    match kind {
        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => "browser_exited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => "render_exited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => "render_unresponsive",
        COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED => "frame_render_exited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED => "utility_exited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_SANDBOX_HELPER_PROCESS_EXITED => "sandbox_helper_exited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED => "gpu_exited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_PLUGIN_PROCESS_EXITED => "ppapi_plugin_exited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_PPAPI_BROKER_PROCESS_EXITED => "ppapi_broker_exited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED => "unknown_exited",
        _ => "other",
    }
}

fn process_failed_reason_name(reason: COREWEBVIEW2_PROCESS_FAILED_REASON) -> &'static str {
    match reason {
        COREWEBVIEW2_PROCESS_FAILED_REASON_UNEXPECTED => "unexpected",
        COREWEBVIEW2_PROCESS_FAILED_REASON_UNRESPONSIVE => "unresponsive",
        COREWEBVIEW2_PROCESS_FAILED_REASON_TERMINATED => "terminated",
        COREWEBVIEW2_PROCESS_FAILED_REASON_CRASHED => "crashed",
        COREWEBVIEW2_PROCESS_FAILED_REASON_LAUNCH_FAILED => "launch_failed",
        COREWEBVIEW2_PROCESS_FAILED_REASON_OUT_OF_MEMORY => "out_of_memory",
        COREWEBVIEW2_PROCESS_FAILED_REASON_PROFILE_DELETED => "profile_deleted",
        _ => "other",
    }
}

pub fn attach_webview_process_failed_observer(
    controller: &ICoreWebView2Controller,
    on_failed: impl Fn(String) + 'static,
) -> Result<(), &'static str> {
    let webview = unsafe { controller.CoreWebView2() }.map_err(|_| "webview-core-unavailable")?;
    let mut token = 0i64;
    let handler = ProcessFailedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
            let _ = unsafe { args.ProcessFailedKind(&mut kind) };
            let kind_name = process_failed_kind_name(kind);
            let detail = if let Ok(args2) = args.cast::<ICoreWebView2ProcessFailedEventArgs2>() {
                let mut reason = COREWEBVIEW2_PROCESS_FAILED_REASON::default();
                let _ = unsafe { args2.Reason(&mut reason) };
                let mut exit_code = 0i32;
                let _ = unsafe { args2.ExitCode(&mut exit_code) };
                format!(
                    "kind={kind_name} reason={} exit_code={exit_code}",
                    process_failed_reason_name(reason)
                )
            } else {
                format!("kind={kind_name}")
            };
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_failed(detail)));
        }
        Ok(())
    }));
    unsafe { webview.add_ProcessFailed(&handler, &mut token) }
        .map_err(|_| "webview-process-failed-hook-failed")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exception_names_cover_common_crash_codes() {
        assert_eq!(exception_code_name(0xC000_0005), "ACCESS_VIOLATION");
        assert_eq!(exception_code_name(0xC000_00FD), "STACK_OVERFLOW");
        assert_eq!(exception_code_name(0xC000_0374), "HEAP_CORRUPTION");
        assert_eq!(exception_code_name(0x1234_5678), "UNKNOWN_EXCEPTION");
    }

    #[test]
    fn basename_strips_directory_and_username_paths() {
        let wide: Vec<u16> = r"C:\Users\secret_user\AppData\Local\Zabor\zabor-hybrid.exe"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let base = extract_basename_utf16(&wide);
        let mut writer = StackWriter::new();
        writer.push_ascii_lossy_utf16(base);
        let out = std::str::from_utf8(writer.as_bytes()).unwrap();
        assert_eq!(out, "zabor-hybrid.exe");
        assert!(!out.contains("secret_user"));
    }

    #[test]
    fn stack_writer_formats_decimal_and_hex_without_allocation() {
        let mut writer = StackWriter::new();
        writer.push_str("code=0x");
        writer.push_u64_hex(0xC000_0005, 8);
        writer.push_str(" tid=");
        writer.push_u64_dec(4209);
        assert_eq!(
            std::str::from_utf8(writer.as_bytes()).unwrap(),
            "code=0xC0000005 tid=4209"
        );
    }
}
