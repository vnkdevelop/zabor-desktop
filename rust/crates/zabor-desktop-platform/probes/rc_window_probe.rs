use std::marker::PhantomData;
use std::rc::Rc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, GetForegroundWindow, GetPropW, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindow, IsWindowVisible, SendMessageW, SetWindowPos, ShowWindow, GWL_EXSTYLE, GWLP_WNDPROC, HTTRANSPARENT, MA_NOACTIVATE, SW_HIDE, SW_SHOWMINNOACTIVE, SWP_NOACTIVATE, SWP_SHOWWINDOW, WM_MOUSEACTIVATE, WM_NCHITTEST, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP};
use zabor_desktop_platform::rc_window::{pump, IndicatorWindow, Rect, ViewerWindow};
use zabor_input::desktop::{host_pill_bounds, passive_host_style, CleanupObservation, CleanupState, HostSurface, PassiveHostWindow};
use zabor_input::CaptureLease;

type Result<T> = std::result::Result<T, &'static str>;

struct Window {
    handle: HWND,
    affinity: PhantomData<Rc<()>>,
}

impl Window {
    fn hidden(owner: Option<HWND>) -> Result<Self> {
        let window = unsafe {
            CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"), w!("zabor-hybrid-passive-rc-window-probe"), WS_POPUP,
                80, 80, 480, 300, owner, None, None, None)
        }.map_err(|_| "owned-window-create")?;
        Ok(Self { handle: window, affinity: PhantomData })
    }

    fn id(&self) -> u64 { self.handle.0 as usize as u64 }

    fn show(&self, width: i32, height: i32) -> Result<()> {
        unsafe { SetWindowPos(self.handle, None, 80, 80, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW) }
            .map_err(|_| "owned-window-show")?;
        pump();
        Ok(())
    }

    fn hide(&self) {
        unsafe { let _ = ShowWindow(self.handle, SW_HIDE); }
        pump();
    }

    fn destroy(&mut self) -> Result<()> {
        if self.handle.0.is_null() { return Ok(()); }
        let window = self.handle;
        unsafe { DestroyWindow(window) }.map_err(|_| "owned-window-destroy")?;
        ensure(!unsafe { IsWindow(Some(window)) }.as_bool(), "owned-window-destroy-receipt")?;
        self.handle = HWND::default();
        Ok(())
    }
}

impl Drop for Window {
    fn drop(&mut self) { let _ = self.destroy(); }
}

fn ensure(condition: bool, step: &'static str) -> Result<()> {
    if condition { Ok(()) } else { Err(step) }
}

fn foreground() -> HWND { unsafe { GetForegroundWindow() } }

fn absent(window: HWND, property: PCWSTR) -> bool {
    unsafe { GetPropW(window, property) }.0.is_null()
}

fn probe() -> Result<()> {
    let original_foreground = foreground();
    let mut root = Window::hidden(None)?;
    ensure(ViewerWindow::attach(0).is_err(), "zero-viewer-rejected")?;
    ensure(ViewerWindow::attach(root.id()).is_err(), "hidden-viewer-rejected")?;
    let mut foreign_checked = false;
    if !original_foreground.0.is_null() {
        let mut process = 0;
        unsafe { GetWindowThreadProcessId(original_foreground, Some(&mut process)); }
        if process != 0 && process != unsafe { GetCurrentProcessId() } {
            ensure(ViewerWindow::attach(original_foreground.0 as usize as u64).is_err(), "foreign-viewer-rejected")?;
            foreign_checked = true;
        }
    }
    root.show(480, 300)?;
    ensure(foreground() == original_foreground, "viewer-no-activation")?;
    let viewer = ViewerWindow::attach(root.id()).map_err(|_| "visible-viewer-attach")?;
    ensure(viewer.handle() == Some(root.id()), "viewer-handle-current")?;
    ensure(ViewerWindow::attach(root.id()).is_err(), "duplicate-viewer-rejected")?;
    let (initial, scale) = viewer.metrics().ok_or("viewer-metrics")?;
    ensure(initial.width == 480 && initial.height == 300 && scale.is_finite() && scale > 0.0, "viewer-client-dpi")?;
    ensure(!viewer.focused() && !viewer.modal(), "unfocused-viewer-not-authorized")?;
    root.show(640, 360)?;
    let (resized, resized_scale) = viewer.metrics().ok_or("resized-viewer-metrics")?;
    ensure(resized.width == 640 && resized.height == 360 && resized_scale == scale, "viewer-resize")?;
    let mut popup = Window::hidden(Some(root.handle))?;
    popup.show(220, 100)?;
    ensure(viewer.modal(), "visible-owned-popup-blocks")?;
    ensure(foreground() == original_foreground, "popup-no-activation")?;
    popup.hide();
    ensure(!viewer.modal(), "hidden-owned-popup-clears")?;
    popup.destroy()?;
    unsafe { let _ = ShowWindow(root.handle, SW_SHOWMINNOACTIVE); }
    pump();
    ensure(ViewerWindow::attach(root.id()).is_err() && !viewer.focused(), "minimized-viewer-rejected")?;
    root.hide();
    ensure(ViewerWindow::attach(root.id()).is_err(), "hidden-again-viewer-rejected")?;
    drop(viewer);
    ensure(absent(root.handle, w!("ZaborHybridControlViewerOwner")), "viewer-owner-property-removed")?;
    root.destroy()?;
    let mut replacement = Window::hidden(None)?;
    replacement.show(480, 300)?;
    let replacement_viewer = ViewerWindow::attach(replacement.id()).map_err(|_| "replacement-viewer-attach")?;
    let old = replacement.handle;
    replacement.destroy()?;
    ensure(replacement_viewer.handle().is_none() && replacement_viewer.metrics().is_none()
        && !replacement_viewer.focused() && replacement_viewer.modal(), "destroyed-viewer-fails-closed")?;
    drop(replacement_viewer);
    ensure(!unsafe { IsWindow(Some(old)) }.as_bool(), "destroyed-viewer-stays-destroyed")?;

    ensure(IndicatorWindow::hidden("").is_err() && IndicatorWindow::hidden("invalid\nname").is_err(), "indicator-name-validation")?;
    let mut indicator = IndicatorWindow::hidden("zabor-hybrid-passive-rc-window-probe").map_err(|_| "indicator-hidden-create")?;
    let id = indicator.hidden_handle().map_err(|_| "indicator-hidden-receipt")?;
    let handle = HWND(id as usize as *mut _);
    let style = unsafe { GetWindowLongPtrW(handle, GWL_EXSTYLE) };
    let procedure = unsafe { GetWindowLongPtrW(handle, GWLP_WNDPROC) };
    let capture = CaptureLease::new(None);
    capture.update(zabor_input::Rect { left: 80, top: 80, width: 480, height: 300 });
    let observation = CleanupObservation::default();
    let mut surface = HostSurface::attach_hidden(id, capture.clone(), observation.clone()).map_err(|_| "host-surface-attach")?;
    let mut passive = PassiveHostWindow::attach_hidden(id, observation.clone()).map_err(|_| "passive-window-attach")?;
    let bounds = host_pill_bounds(capture.snapshot().ok_or("geometry-fixture-current")?, indicator.size()).ok_or("pill-bounds")?;
    surface.present(bounds, || true).map_err(|_| "host-surface-present")?;
    indicator.present_no_activate(Rect { left: bounds.left, top: bounds.top, width: bounds.width, height: bounds.height })
        .map_err(|_| "indicator-native-present")?;
    passive.reassert().map_err(|_| "passive-window-reassert")?;
    passive.verify().map_err(|_| "passive-window-verify")?;
    pump();
    ensure(unsafe { IsWindowVisible(handle) }.as_bool() && indicator.hidden_handle().is_err(), "indicator-visible-receipt")?;
    let active_style = unsafe { GetWindowLongPtrW(handle, GWL_EXSTYLE) } as u32;
    ensure(active_style == passive_host_style(active_style)
        && active_style & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT).0
            == (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT).0, "indicator-passive-style")?;
    let mut actual = RECT::default();
    unsafe { GetWindowRect(handle, &mut actual) }.map_err(|_| "indicator-window-rect")?;
    ensure(actual.left == bounds.left && actual.top == bounds.top
        && actual.right - actual.left == bounds.width && actual.bottom - actual.top == bounds.height, "indicator-bounds")?;
    ensure(unsafe { SendMessageW(handle, WM_MOUSEACTIVATE, Some(WPARAM(0)), Some(LPARAM(0))) }.0 == MA_NOACTIVATE as isize,
        "indicator-mouse-no-activate")?;
    ensure(unsafe { SendMessageW(handle, WM_NCHITTEST, Some(WPARAM(0)), Some(LPARAM(0))) }.0 == HTTRANSPARENT as isize,
        "indicator-hit-transparent")?;
    ensure(foreground() == original_foreground, "indicator-keeps-foreground")?;
    indicator.hide().map_err(|_| "indicator-hide")?;
    passive.finish().map_err(|_| "passive-detach")?;
    surface.finish().map_err(|_| "host-surface-restore")?;
    ensure(observation.state() == CleanupState::Restored && absent(handle, w!("Zabor.NativeRc.PassiveHandoff"))
        && absent(handle, w!("Zabor.NativeRc.HostSurfaceLease")), "native-surface-cleanup-receipts")?;
    ensure(unsafe { GetWindowLongPtrW(handle, GWL_EXSTYLE) } == style
        && unsafe { GetWindowLongPtrW(handle, GWLP_WNDPROC) } == procedure, "native-style-procedure-restored")?;
    passive.finish().map_err(|_| "repeat-passive-detach")?;
    surface.finish().map_err(|_| "repeat-host-surface-restore")?;
    indicator.destroy().map_err(|_| "indicator-destroy")?;
    indicator.destroy().map_err(|_| "repeat-indicator-destroy")?;
    ensure(!unsafe { IsWindow(Some(handle)) }.as_bool(), "indicator-destroy-receipt")?;

    let mut denied = IndicatorWindow::hidden("zabor-hybrid-passive-rc-denial-probe").map_err(|_| "denial-indicator-create")?;
    let denied_id = denied.hidden_handle().map_err(|_| "denial-indicator-hidden")?;
    let denied_handle = HWND(denied_id as usize as *mut _);
    let denied_capture = CaptureLease::new(None);
    denied_capture.update(zabor_input::Rect { left: 80, top: 80, width: 480, height: 300 });
    let denied_observation = CleanupObservation::default();
    let mut denied_surface = HostSurface::attach_hidden(denied_id, denied_capture, denied_observation.clone())
        .map_err(|_| "denial-surface-attach")?;
    ensure(denied_surface.present(bounds, || false).is_err(), "denied-presentation-rejected")?;
    ensure(!unsafe { IsWindowVisible(denied_handle) }.as_bool() && denied_observation.state() == CleanupState::Restored,
        "denied-presentation-stays-hidden-restored")?;
    denied.destroy().map_err(|_| "denial-indicator-destroy")?;
    ensure(foreground() == original_foreground, "final-foreground-unchanged")?;
    println!("{{\"schemaVersion\":1,\"scope\":\"passive-owned-win32-primitives\",\"viewer\":\"ownership-size-dpi-popup-hide-minimize-destruction\",\"clientPixels\":[{},{}],\"resizedClientPixels\":[{},{}],\"dpiScale\":{scale},\"resizedDpiScale\":{resized_scale},\"foreignForegroundRejected\":{foreign_checked},\"indicator\":\"visible-passive-bounds-style-procedure-restoration-destruction\",\"indicatorBounds\":[{},{},{},{}],\"captureGeometry\":\"manual-fixture-not-capture\",\"foregroundUnchanged\":true,\"nativeSurfaceCleanup\":true,\"cursorTested\":false,\"requestAckFrameTested\":false,\"originalWorkerReleaseTested\":false,\"nativeRcAcceptance\":false,\"installedAcceptance\":false}}",
        initial.width, initial.height, resized.width, resized.height, actual.left, actual.top, actual.right - actual.left, actual.bottom - actual.top);
    Ok(())
}

fn main() {
    if std::env::args().skip(1).collect::<Vec<_>>() != ["--local-rc-window-probe"] {
        eprintln!("rc-window-probe-arguments-rejected");
        std::process::exit(2);
    }
    if let Err(step) = probe() {
        eprintln!("rc-window-probe-failed:{step}");
        std::process::exit(1);
    }
}
