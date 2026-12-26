use crate::rc_contract::Reference;
use crate::rc_guard::Error;
use crate::rc_host::OwnedIndicatorWindow;
use crate::rc_native::ViewerSurface;
use zabor_desktop_platform::rc_window::{IndicatorWindow, ViewerWindow};
use zabor_input::{InputError, Rect};
use zabor_native::voice::ControlTarget;

pub struct NativeViewerWindow {
    window: ViewerWindow,
    reference: Option<Reference>,
    target: Option<ControlTarget>,
    bounds: Option<[f64; 4]>,
    blocked: bool,
}

impl NativeViewerWindow {
    pub fn attach(handle: u64) -> Result<Self, Error> {
        Ok(Self { window: ViewerWindow::attach(handle).map_err(|_| Error::Prerequisite)?, reference: None, target: None, bounds: None, blocked: false })
    }
}

pub fn bounded(client: Rect, bounds: [f64; 4], scale: f64) -> bool {
    zabor_input::desktop::physical_viewport(bounds, scale).is_some_and(|area|
        client.valid() && area.left >= 0 && area.top >= 0
            && i64::from(area.left) + i64::from(area.width) <= i64::from(client.width)
            && i64::from(area.top) + i64::from(area.height) <= i64::from(client.height))
}

impl ViewerSurface for NativeViewerWindow {
    fn window(&self) -> Option<u64> { self.window.handle() }
    fn focused(&self) -> bool { self.window.focused() }
    fn modal(&self) -> bool { self.blocked || self.window.modal() }

    fn layout(&self) -> Option<([f64; 4], f64)> {
        let (client, scale) = self.window.metrics()?;
        let bounds = self.bounds?;
        let client = Rect { left: client.left, top: client.top, width: client.width, height: client.height };
        bounded(client, bounds, scale).then_some((bounds, scale))
    }

    fn source_current(&self, source_handle: &str) -> bool {
        self.reference.as_ref().is_some_and(|reference| reference.source_handle == source_handle)
            && self.target.as_ref().is_some_and(|target| !target.is_retired() && target.request().is_some())
    }

    fn select(&mut self, reference: &Reference, target: &ControlTarget) -> Result<(), Error> {
        if !self.window.focused() || self.window.modal() || target.is_retired() || target.request().is_none()
            || reference.peer != target.peer { return Err(Error::Prerequisite); }
        self.window.metrics().ok_or(Error::Prerequisite)?;
        self.reference = Some(reference.clone());
        self.target = Some(target.clone());
        self.blocked = false;
        self.bounds = None;
        Ok(())
    }

    fn hints(&mut self, source_handle: &str, bounds: [f64; 4], blocked: bool) -> Result<(), Error> {
        if !self.source_current(source_handle) { return Err(Error::Stale); }
        if blocked { self.blocked = true; }
        let (client, scale) = self.window.metrics().ok_or(Error::Prerequisite)?;
        let client = Rect { left: client.left, top: client.top, width: client.width, height: client.height };
        if !bounded(client, bounds, scale) { self.blocked = true; return Err(Error::Invalid); }
        self.bounds = Some(bounds);
        Ok(())
    }
}

pub struct NativeIndicatorWindow(IndicatorWindow);

impl NativeIndicatorWindow {
    pub fn hidden(name: &str) -> Result<Self, InputError> {
        IndicatorWindow::hidden(name).map(Self).map_err(|_| InputError::Unavailable)
    }
}

impl OwnedIndicatorWindow for NativeIndicatorWindow {
    fn hidden_handle(&self) -> Result<u64, InputError> { self.0.hidden_handle().map_err(|_| InputError::Unavailable) }
    fn size(&self) -> Result<(i32, i32), InputError> { Ok(self.0.size()) }
    fn hide(&mut self) -> Result<(), InputError> { self.0.hide().map_err(|_| InputError::Cleanup) }
    fn destroy(&mut self) -> Result<(), InputError> { self.0.destroy().map_err(|_| InputError::Cleanup) }
    fn present_no_activate(&mut self, bounds: Rect) -> Result<(), InputError> {
        self.0.present_no_activate(zabor_desktop_platform::rc_window::Rect { left: bounds.left, top: bounds.top, width: bounds.width, height: bounds.height }).map_err(|_| InputError::Unavailable)
    }
}

pub fn pump() { zabor_desktop_platform::rc_window::pump(); }
