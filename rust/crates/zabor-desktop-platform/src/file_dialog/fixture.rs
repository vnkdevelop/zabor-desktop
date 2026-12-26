use super::*;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path};
use std::time::Duration;
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EnumChildWindows, GetClassNameW, GetDlgCtrlID, GetDlgItem, GetWindow,
    IsWindowVisible, PeekMessageW, TranslateMessage, BM_CLICK, GW_OWNER, MSG, PM_REMOVE,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

pub const MARKER: &[u8] = b"zabor-owned-dialog-fixture-v1\n";

pub struct Fixture {
    owner: Arc<Owner>,
    root: PathBuf,
    canonical_root: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct Window(HWND);

impl Drop for Window {
    fn drop(&mut self) {
        if unsafe { IsWindow(Some(self.0)) }.as_bool() {
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }
}

fn marked(root: &Path) -> Result<PathBuf, DialogError> {
    let approved =
        PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(DialogError)?).join("Temp");
    if root.parent() != Some(approved.as_path())
        || !root
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("zabor-hybrid-"))
        || root.ancestors().any(|path| {
            std::fs::symlink_metadata(path)
                .map_or(true, |metadata| metadata.file_attributes() & 0x400 != 0)
        })
        || std::fs::symlink_metadata(root.join("owned.dialog.fixture")).map_or(true, |metadata| {
            !metadata.is_file() || metadata.file_attributes() & 0x400 != 0
        })
        || std::fs::read(root.join("owned.dialog.fixture")).map_err(|_| DialogError)? != MARKER
    {
        return Err(DialogError);
    }
    std::fs::canonicalize(root).map_err(|_| DialogError)
}

pub(super) fn verify_selection(owner: &Owner, path: &Path) -> Result<(), DialogError> {
    let expected = owner.initial_path.lock().map_err(|_| DialogError)?;
    if let Some(expected) = expected.as_ref() {
        if path.file_name() != expected.file_name()
            || std::fs::canonicalize(path.parent().ok_or(DialogError)?).map_err(|_| DialogError)?
                != std::fs::canonicalize(expected.parent().ok_or(DialogError)?)
                    .map_err(|_| DialogError)?
        {
            return Err(DialogError);
        }
    }
    Ok(())
}

impl Fixture {
    pub fn new(root: &Path) -> Result<Self, DialogError> {
        let marked_root = marked(root)?;
        let stop = Arc::new(AtomicBool::new(false));
        let ending = stop.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("zabor-owned-dialog-fixture".into())
            .spawn(move || {
                let window = unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        w!("STATIC"),
                        w!("zabor-hybrid-owned-dialog-fixture"),
                        WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                        80,
                        80,
                        640,
                        400,
                        None,
                        None,
                        None,
                        None,
                    )
                }
                .map(Window)
                .map_err(|_| DialogError);
                let window = match window {
                    Ok(window) => window,
                    Err(error) => {
                        let _ = sender.send(Err(error));
                        return;
                    }
                };
                let owner = Owner::bind(window.0 .0 as usize);
                if sender.send(owner).is_err() {
                    return;
                }
                while !ending.load(Ordering::Acquire)
                    && unsafe { IsWindow(Some(window.0)) }.as_bool()
                {
                    let mut message = MSG::default();
                    while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                        unsafe {
                            let _ = TranslateMessage(&message);
                            DispatchMessageW(&message);
                        }
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
            .map_err(|_| DialogError)?;
        match receiver.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(owner)) => Ok(Self {
                owner,
                root: root.to_path_buf(),
                canonical_root: marked_root,
                stop,
                thread: Some(thread),
            }),
            _ => {
                stop.store(true, Ordering::Release);
                let _ = thread.join();
                Err(DialogError)
            }
        }
    }

    pub fn owner(&self) -> Arc<Owner> {
        self.owner.clone()
    }

    pub fn prefill(&self, name: &str) -> Result<(), DialogError> {
        let mut components = Path::new(name).components();
        if !matches!(components.next(), Some(Component::Normal(_)))
            || components.next().is_some()
            || name.contains(['/', '\\', ':'])
            || name.chars().any(char::is_control)
            || self.visible()
            || marked(&self.root)? != self.canonical_root
        {
            return Err(DialogError);
        }
        *self.owner.initial_path.lock().map_err(|_| DialogError)? = Some(self.root.join(name));
        Ok(())
    }

    fn dialog(&self) -> Option<HWND> {
        let window = HWND(self.owner.fixture_dialog.load(Ordering::Acquire) as *mut _);
        let mut process = 0;
        let thread = unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
        let mut class = [0; 32];
        let count = unsafe { GetClassNameW(window, &mut class) };
        (self.owner.current()
            && window.0 as usize != 0
            && process == self.owner.process
            && thread != self.owner.thread
            && unsafe { IsWindowVisible(window) }.as_bool()
            && unsafe { GetWindow(window, GW_OWNER) }.ok() == Some(self.owner.window())
            && count > 0
            && String::from_utf16_lossy(&class[..count as usize]) == "#32770")
            .then_some(window)
    }

    pub fn visible(&self) -> bool {
        self.dialog().is_some()
    }

    pub fn enabled(&self) -> bool {
        self.owner.current() && unsafe { IsWindowEnabled(self.owner.window()) }.as_bool()
    }

    pub fn retire_window(&self) -> Result<(), DialogError> {
        if !self.owner.current() {
            return Err(DialogError);
        }
        unsafe { PostMessageW(Some(self.owner.window()), WM_CLOSE, WPARAM(0), LPARAM(0)) }
            .map_err(|_| DialogError)
    }

    pub fn accept(&self) -> Result<(), DialogError> {
        let dialog = self.dialog().ok_or(DialogError)?;
        unsafe extern "system" fn visit(window: HWND, parameter: LPARAM) -> windows::core::BOOL {
            let found = unsafe { &mut *(parameter.0 as *mut bool) };
            let mut class = [0; 32];
            let count = unsafe { GetClassNameW(window, &mut class) };
            if count > 0
                && String::from_utf16_lossy(&class[..count as usize]) == "Edit"
                && matches!(unsafe { GetDlgCtrlID(window) }, 1001 | 1148)
            {
                *found = true;
            }
            true.into()
        }
        let mut filename = false;
        let _ = unsafe {
            EnumChildWindows(
                Some(dialog),
                Some(visit),
                LPARAM((&mut filename as *mut bool) as isize),
            )
        };
        if !filename || !unsafe { IsWindowVisible(dialog) }.as_bool() {
            return Err(DialogError);
        }
        let button = unsafe { GetDlgItem(Some(dialog), 1) }.map_err(|_| DialogError)?;
        let mut class = [0; 32];
        let count = unsafe { GetClassNameW(button, &mut class) };
        if count <= 0 || String::from_utf16_lossy(&class[..count as usize]) != "Button" {
            return Err(DialogError);
        }
        unsafe { PostMessageW(Some(button), BM_CLICK, WPARAM(0), LPARAM(0)) }
            .map_err(|_| DialogError)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_requires_exact_marked_owned_root_and_rejects_foreign_selected_results() {
        let approved =
            PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("Temp");
        let root = tempfile::Builder::new()
            .prefix("zabor-hybrid-dialog-helper-")
            .tempdir_in(&approved)
            .unwrap();
        assert!(Fixture::new(root.path()).is_err());
        std::fs::write(root.path().join("owned.dialog.fixture"), MARKER).unwrap();
        let fixture = Fixture::new(root.path()).unwrap();
        assert!(fixture.enabled() && !fixture.visible());
        for name in ["../foreign", "C:\\foreign", "file:stream", "bad\0name", ""] {
            assert!(fixture.prefill(name).is_err());
        }
        fixture.prefill("owned-target.bin").unwrap();
        assert!(fixture.accept().is_err());
        assert!(verify_selection(&fixture.owner, &root.path().join("owned-target.bin")).is_ok());
        assert!(verify_selection(&fixture.owner, &root.path().join("foreign.bin")).is_err());
        assert!(verify_selection(&fixture.owner, &approved.join("owned-target.bin")).is_err());
        std::fs::write(root.path().join("owned.dialog.fixture"), b"not owned").unwrap();
        assert!(fixture.prefill("owned-target.bin").is_err());
        drop(fixture);
        root.close().unwrap();
    }
}
