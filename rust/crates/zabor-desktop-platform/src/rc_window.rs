use std::ffi::c_void;
use std::marker::PhantomData;
use std::rc::Rc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect, SetBkMode, SetTextColor, DT_CENTER, DT_SINGLELINE, DT_VCENTER, PAINTSTRUCT, TRANSPARENT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetForegroundWindow, GetPropW, GetWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, PeekMessageW, RegisterClassW, RemovePropW, SetPropW, SetWindowPos, ShowWindow, TranslateMessage, GW_ENABLEDPOPUP, HWND_TOPMOST, MSG, PM_REMOVE, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_PAINT, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP};

#[derive(Clone, Copy)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    fn valid(self) -> bool {
        self.width > 0 && self.height > 0 && self.width <= 65536 && self.height <= 65536
            && self.left.checked_add(self.width).is_some() && self.top.checked_add(self.height).is_some()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Error;

fn hwnd(value: u64) -> Option<HWND> {
    usize::try_from(value).ok().filter(|value| *value != 0).map(|value| HWND(value as *mut c_void))
}

fn owned(window: HWND) -> bool {
    let mut process = 0;
    unsafe {
        IsWindow(Some(window)).as_bool()
            && GetWindowThreadProcessId(window, Some(&mut process)) != 0
            && process == GetCurrentProcessId()
    }
}

pub struct ViewerWindow {
    handle: u64,
    identity: Box<u8>,
    affinity: PhantomData<Rc<()>>,
}

impl ViewerWindow {
    pub fn attach(handle: u64) -> Result<Self, Error> {
        let window = hwnd(handle).filter(|window| owned(*window)).ok_or(Error)?;
        if unsafe { !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool() } {
            return Err(Error);
        }
        let identity = Box::new(0u8);
        unsafe {
            if !GetPropW(window, w!("ZaborHybridControlViewerOwner")).is_invalid() { return Err(Error); }
            SetPropW(window, w!("ZaborHybridControlViewerOwner"), Some(HANDLE(identity.as_ref() as *const u8 as *mut c_void))).map_err(|_| Error)?;
        }
        Ok(Self { handle, identity, affinity: PhantomData })
    }

    fn current(&self) -> Option<HWND> {
        hwnd(self.handle).filter(|window| owned(*window) && unsafe {
            GetPropW(*window, w!("ZaborHybridControlViewerOwner")).0 == self.identity.as_ref() as *const u8 as *mut c_void
        })
    }

    pub fn metrics(&self) -> Option<(Rect, f64)> {
        let window = self.current()?;
        let mut rect = RECT::default();
        unsafe { GetClientRect(window, &mut rect).ok()?; }
        let scale = f64::from(unsafe { GetDpiForWindow(window) }) / 96.0;
        let client = Rect { left: 0, top: 0, width: rect.right.checked_sub(rect.left)?, height: rect.bottom.checked_sub(rect.top)? };
        (client.valid() && scale.is_finite() && scale > 0.0).then_some((client, scale))
    }
}

impl ViewerWindow {
    pub fn handle(&self) -> Option<u64> {
        self.current().map(|_| self.handle)
    }

    pub fn focused(&self) -> bool {
        self.current().is_some_and(|window| unsafe {
            GetForegroundWindow() == window && IsWindowVisible(window).as_bool()
                && !IsIconic(window).as_bool() && IsWindowEnabled(window).as_bool()
        })
    }

    pub fn modal(&self) -> bool {
        self.current().is_none_or(|window| unsafe {
            GetWindow(window, GW_ENABLEDPOPUP).is_ok_and(|popup| popup != window && IsWindowVisible(popup).as_bool())
        })
    }

}

impl Drop for ViewerWindow {
    fn drop(&mut self) {
        if let Some(window) = self.current() {
            unsafe { let _ = RemovePropW(window, w!("ZaborHybridControlViewerOwner")); }
        }
    }
}

unsafe extern "system" fn indicator_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_MOUSEACTIVATE => LRESULT(3),
        WM_NCHITTEST => LRESULT(-1),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = unsafe { BeginPaint(window, &mut paint) };
            let mut rect = RECT::default();
            let mut text = vec![0u16; unsafe { GetWindowTextLengthW(window) }.max(0) as usize + 1];
            unsafe {
                let _ = GetClientRect(window, &mut rect);
                let brush = CreateSolidBrush(COLORREF(0x002b2020));
                FillRect(dc, &rect, brush);
                let _ = DeleteObject(brush.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, COLORREF(0x00ffffff));
                let length = GetWindowTextW(window, &mut text).max(0) as usize;
                DrawTextW(dc, &mut text[..length], &mut rect, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
                let _ = EndPaint(window, &paint);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

pub struct IndicatorWindow {
    handle: u64,
    affinity: PhantomData<Rc<()>>,
}

impl IndicatorWindow {
    pub fn hidden(name: &str) -> Result<Self, Error> {
        if name.is_empty() || name.len() > 4096 || name.chars().any(char::is_control) { return Err(Error); }
        let title: Vec<u16> = name.to_lowercase().encode_utf16().chain(Some(0)).collect();
        let window = unsafe {
            let instance = GetModuleHandleW(None).map_err(|_| Error)?;
            let class = WNDCLASSW { lpfnWndProc: Some(indicator_proc), hInstance: instance.into(), lpszClassName: w!("ZaborHybridNativeControlIndicator"), ..Default::default() };
            RegisterClassW(&class);
            CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                class.lpszClassName, PCWSTR(title.as_ptr()), WS_POPUP, 0, 0, 160, 32,
                None, None, Some(instance.into()), None).map_err(|_| Error)?
        };
        let handle = window.0 as usize as u64;
        if !owned(window) || unsafe { IsWindowVisible(window).as_bool() } {
            unsafe { let _ = DestroyWindow(window); }
            return Err(Error);
        }
        Ok(Self { handle, affinity: PhantomData })
    }
}

impl IndicatorWindow {
    pub fn hidden_handle(&self) -> Result<u64, Error> {
        let window = hwnd(self.handle).filter(|window| owned(*window)).ok_or(Error)?;
        if unsafe { IsWindowVisible(window).as_bool() } { Err(Error) } else { Ok(self.handle) }
    }

    pub fn size(&self) -> (i32, i32) { (160, 32) }

    pub fn present_no_activate(&mut self, bounds: Rect) -> Result<(), Error> {
        let window = hwnd(self.handle).filter(|window| owned(*window)).ok_or(Error)?;
        if !bounds.valid() { return Err(Error); }
        unsafe {
            SetWindowPos(window, Some(HWND_TOPMOST), bounds.left, bounds.top, bounds.width, bounds.height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW).map_err(|_| Error)?;
            let _ = InvalidateRect(Some(window), None, false);
        }
        Ok(())
    }

    pub fn hide(&mut self) -> Result<(), Error> {
        if self.handle == 0 { return Ok(()); }
        let window = hwnd(self.handle).filter(|window| owned(*window)).ok_or(Error)?;
        unsafe { let _ = ShowWindow(window, SW_HIDE); }
        if unsafe { IsWindowVisible(window).as_bool() } { Err(Error) } else { Ok(()) }
    }

    pub fn destroy(&mut self) -> Result<(), Error> {
        if self.handle == 0 { return Ok(()); }
        let window = hwnd(self.handle).filter(|window| owned(*window)).ok_or(Error)?;
        self.hide()?;
        unsafe { DestroyWindow(window).map_err(|_| Error)?; }
        if unsafe { IsWindow(Some(window)).as_bool() } { return Err(Error); }
        self.handle = 0;
        Ok(())
    }
}

impl Drop for IndicatorWindow {
    fn drop(&mut self) {
        let _ = self.destroy();
    }
}

pub fn pump() {
    let mut message = MSG::default();
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}
