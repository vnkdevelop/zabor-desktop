use std::cell::RefCell;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use windows::core::{w, Interface, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::Ole::IOleWindow;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog, IShellItem,
    FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
    FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetAncestor, GetPropW, GetWindowThreadProcessId, IsWindow,
    KillTimer, PostMessageW, RemovePropW, SetPropW, SetTimer, GA_ROOT, HWND_MESSAGE,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE,
};

const OWNER_PROPERTY: PCWSTR = w!("ZABOR.Hybrid.FileDialog.Owner");
const CANCELLED: HRESULT = HRESULT(0x8007_04c7_u32 as i32);

fn save_dialog_filters(name: &str) -> (Option<String>, Vec<(String, String)>) {
    let path = std::path::Path::new(name);
    let stem = path.file_stem().and_then(|value| value.to_str()).unwrap_or("");
    if stem.is_empty() {
        return (None, Vec::new());
    }
    let Some(ext) = path
        .extension()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty() && value.len() <= 16 && value.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map(|value| value.to_ascii_lowercase())
    else {
        return (None, Vec::new());
    };
    let primary = match ext.as_str() {
        "jpg" | "jpeg" => ("JPEG (*.jpg;*.jpeg)".to_owned(), "*.jpg;*.jpeg".to_owned()),
        "png" => ("PNG (*.png)".to_owned(), "*.png".to_owned()),
        "gif" => ("GIF (*.gif)".to_owned(), "*.gif".to_owned()),
        "webp" => ("WEBP (*.webp)".to_owned(), "*.webp".to_owned()),
        "bmp" => ("BMP (*.bmp)".to_owned(), "*.bmp".to_owned()),
        _ => (
            format!("{} (*.{ext})", ext.to_ascii_uppercase()),
            format!("*.{ext}"),
        ),
    };
    (Some(ext), vec![primary, ("*.*".to_owned(), "*.*".to_owned())])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DialogError;

impl std::fmt::Display for DialogError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("native-file-dialog-unavailable")
    }
}

impl std::error::Error for DialogError {}

pub struct Owner {
    window: usize,
    process: u32,
    thread: u32,
    cookie: Box<u8>,
    #[cfg(any(test, all(feature = "file-dialog-test-source", debug_assertions)))]
    initial_path: std::sync::Mutex<Option<PathBuf>>,
    #[cfg(all(feature = "file-dialog-test-source", debug_assertions))]
    fixture_dialog: std::sync::atomic::AtomicUsize,
}

impl Owner {
    pub fn bind(window: usize) -> Result<Arc<Self>, DialogError> {
        let window_handle = HWND(window as *mut _);
        let mut process = 0;
        let thread = unsafe { GetWindowThreadProcessId(window_handle, Some(&mut process)) };
        if window == 0
            || !unsafe { IsWindow(Some(window_handle)) }.as_bool()
            || process != unsafe { GetCurrentProcessId() }
            || thread != unsafe { GetCurrentThreadId() }
            || unsafe { GetAncestor(window_handle, GA_ROOT) } != window_handle
            || !unsafe { GetPropW(window_handle, OWNER_PROPERTY) }.is_invalid()
        {
            return Err(DialogError);
        }
        let owner = Arc::new(Self {
            window,
            process,
            thread,
            cookie: Box::new(0),
            #[cfg(any(test, all(feature = "file-dialog-test-source", debug_assertions)))]
            initial_path: std::sync::Mutex::new(None),
            #[cfg(all(feature = "file-dialog-test-source", debug_assertions))]
            fixture_dialog: std::sync::atomic::AtomicUsize::new(0),
        });
        unsafe { SetPropW(window_handle, OWNER_PROPERTY, Some(owner.cookie_handle())) }
            .map_err(|_| DialogError)?;
        Ok(owner)
    }

    fn window(&self) -> HWND {
        HWND(self.window as *mut _)
    }

    fn cookie_handle(&self) -> HANDLE {
        HANDLE((&*self.cookie as *const u8).cast_mut().cast())
    }

    pub fn current(&self) -> bool {
        let mut process = 0;
        unsafe { IsWindow(Some(self.window())) }.as_bool()
            && unsafe { GetWindowThreadProcessId(self.window(), Some(&mut process)) } == self.thread
            && process == self.process
            && unsafe { GetPropW(self.window(), OWNER_PROPERTY) } == self.cookie_handle()
    }

    pub fn capture_window(&self) -> Option<u64> {
        self.current().then_some(self.window as u64)
    }

    pub fn pick_files(
        self: &Arc<Self>,
        cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Option<Vec<PathBuf>>, DialogError> {
        if !self.current() || cancelled() {
            return Ok(None);
        }
        let owner = self.clone();
        std::thread::Builder::new()
            .name("zabor-native-file-dialog".into())
            .spawn(move || owner.pick_on_sta(cancelled))
            .map_err(|_| DialogError)?
            .join()
            .map_err(|_| DialogError)?
    }

    fn pick_on_sta(
        self: &Arc<Self>,
        cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Option<Vec<PathBuf>>, DialogError> {
        let _apartment = Apartment::new()?;
        let dialog: IFileOpenDialog =
            unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }
                .map_err(|_| DialogError)?;
        let common: IFileDialog = dialog.cast().map_err(|_| DialogError)?;
        let options = unsafe { common.GetOptions() }.map_err(|_| DialogError)?;
        unsafe {
            common.SetOptions(
                options
                    | FOS_ALLOWMULTISELECT
                    | FOS_FORCEFILESYSTEM
                    | FOS_FILEMUSTEXIST
                    | FOS_PATHMUSTEXIST
                    | FOS_NOCHANGEDIR,
            )
        }
        .map_err(|_| DialogError)?;
        #[cfg(any(test, all(feature = "file-dialog-test-source", debug_assertions)))]
        self.prefill(&common)?;
        if !self.show(&common, cancelled)? {
            return Ok(None);
        }
        let items = unsafe { dialog.GetResults() }.map_err(|_| DialogError)?;
        let count = unsafe { items.GetCount() }.map_err(|_| DialogError)?;
        if count == 0 || count > 20 {
            return Err(DialogError);
        }
        let mut paths = Vec::with_capacity(count as usize);
        for index in 0..count {
            paths.push(item_path(
                &unsafe { items.GetItemAt(index) }.map_err(|_| DialogError)?,
            )?);
        }
        #[cfg(all(feature = "file-dialog-test-source", debug_assertions))]
        for path in &paths {
            fixture::verify_selection(self, path)?;
        }
        Ok(Some(paths))
    }

    pub fn save_file(
        self: &Arc<Self>,
        name: &str,
        cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Option<PathBuf>, DialogError> {
        if name.is_empty()
            || name.encode_utf16().count() > 255
            || name.contains(['/', '\\', ':'])
            || name.chars().any(char::is_control)
        {
            return Err(DialogError);
        }
        if !self.current() || cancelled() {
            return Ok(None);
        }
        let owner = self.clone();
        let name = name.to_owned();
        std::thread::Builder::new()
            .name("zabor-native-file-dialog".into())
            .spawn(move || owner.save_on_sta(&name, cancelled))
            .map_err(|_| DialogError)?
            .join()
            .map_err(|_| DialogError)?
    }

    fn save_on_sta(
        self: &Arc<Self>,
        name: &str,
        cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Option<PathBuf>, DialogError> {
        let _apartment = Apartment::new()?;
        let dialog: IFileSaveDialog =
            unsafe { CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER) }
                .map_err(|_| DialogError)?;
        let common: IFileDialog = dialog.cast().map_err(|_| DialogError)?;
        let options = unsafe { common.GetOptions() }.map_err(|_| DialogError)?;
        let (default_ext, filter_labels) = save_dialog_filters(name);
        let filter_wide: Vec<(Vec<u16>, Vec<u16>)> = filter_labels
            .iter()
            .map(|(label, spec)| {
                (
                    label.encode_utf16().chain(Some(0)).collect(),
                    spec.encode_utf16().chain(Some(0)).collect(),
                )
            })
            .collect();
        let specs: Vec<COMDLG_FILTERSPEC> = filter_wide
            .iter()
            .map(|(label, spec)| COMDLG_FILTERSPEC {
                pszName: PCWSTR(label.as_ptr()),
                pszSpec: PCWSTR(spec.as_ptr()),
            })
            .collect();
        let default_ext_wide: Option<Vec<u16>> =
            default_ext.map(|ext| ext.encode_utf16().chain(Some(0)).collect());
        let name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        unsafe {
            common
                .SetOptions(
                    options
                        | FOS_FORCEFILESYSTEM
                        | FOS_PATHMUSTEXIST
                        | FOS_NOCHANGEDIR
                        | FOS_OVERWRITEPROMPT,
                )
                .map_err(|_| DialogError)?;
            if !specs.is_empty() {
                common.SetFileTypes(&specs).map_err(|_| DialogError)?;
                common.SetFileTypeIndex(1).map_err(|_| DialogError)?;
            }
            if let Some(ext) = &default_ext_wide {
                common
                    .SetDefaultExtension(PCWSTR(ext.as_ptr()))
                    .map_err(|_| DialogError)?;
            }
            common
                .SetFileName(PCWSTR(name.as_ptr()))
                .map_err(|_| DialogError)?;
        }
        #[cfg(any(test, all(feature = "file-dialog-test-source", debug_assertions)))]
        self.prefill(&common)?;
        if !self.show(&common, cancelled)? {
            return Ok(None);
        }
        let path = item_path(&unsafe { common.GetResult() }.map_err(|_| DialogError)?)?;
        #[cfg(all(feature = "file-dialog-test-source", debug_assertions))]
        fixture::verify_selection(self, &path)?;
        Ok(Some(path))
    }

    fn show(
        self: &Arc<Self>,
        dialog: &IFileDialog,
        cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<bool, DialogError> {
        let timer = Timer::new(self.clone(), dialog.clone(), cancelled.clone())?;
        let shown = if self.current() && !cancelled() {
            unsafe { dialog.Show(Some(self.window())) }
        } else {
            Err(windows::core::Error::from_hresult(CANCELLED))
        };
        timer.finish()?;
        #[cfg(test)]
        assert!(ACTIVE.with(|active| active.borrow().is_none()));
        if !self.current() || cancelled() {
            return Ok(false);
        }
        match shown {
            Ok(()) => Ok(true),
            Err(error) if error.code() == CANCELLED => Ok(false),
            Err(_) => Err(DialogError),
        }
    }

    #[cfg(any(test, all(feature = "file-dialog-test-source", debug_assertions)))]
    fn prefill(&self, dialog: &IFileDialog) -> Result<(), DialogError> {
        use std::os::windows::ffi::OsStrExt;
        let path = self.initial_path.lock().map_err(|_| DialogError)?.clone();
        if let Some(path) = path {
            let parent: Vec<u16> = path
                .parent()
                .ok_or(DialogError)?
                .as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect();
            let folder: IShellItem = unsafe {
                windows::Win32::UI::Shell::SHCreateItemFromParsingName(
                    PCWSTR(parent.as_ptr()),
                    None,
                )
            }
            .map_err(|_| DialogError)?;
            let name: Vec<u16> = path
                .file_name()
                .ok_or(DialogError)?
                .encode_wide()
                .chain(Some(0))
                .collect();
            unsafe {
                dialog.SetFolder(&folder).map_err(|_| DialogError)?;
                dialog
                    .SetFileName(PCWSTR(name.as_ptr()))
                    .map_err(|_| DialogError)?;
            }
        }
        Ok(())
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        if self.current() {
            let _ = unsafe { RemovePropW(self.window(), OWNER_PROPERTY) };
        }
    }
}

struct Apartment;

impl Apartment {
    fn new() -> Result<Self, DialogError> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
            .ok()
            .map_err(|_| DialogError)?;
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn item_path(item: &IShellItem) -> Result<PathBuf, DialogError> {
    let value = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.map_err(|_| DialogError)?;
    struct Allocation(PWSTR);
    impl Drop for Allocation {
        fn drop(&mut self) {
            unsafe { CoTaskMemFree(Some(self.0 .0.cast())) };
        }
    }
    let allocation = Allocation(value);
    let path = OsString::from_wide(unsafe { allocation.0.as_wide() });
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err(DialogError);
    }
    Ok(path)
}

struct Active {
    id: usize,
    timer_window: usize,
    owner: Arc<Owner>,
    dialog: IFileDialog,
    cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    failed: Arc<AtomicBool>,
}

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

struct Timer {
    id: Option<usize>,
    window: HWND,
    failed: Arc<AtomicBool>,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl Timer {
    fn new(
        owner: Arc<Owner>,
        dialog: IFileDialog,
        cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Self, DialogError> {
        if ACTIVE.with(|active| active.borrow().is_some()) {
            return Err(DialogError);
        }
        let failed = Arc::new(AtomicBool::new(false));
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                w!("ZABOR.Hybrid.FileDialog.Cancel"),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .map_err(|_| DialogError)?;
        let id = unsafe { SetTimer(Some(window), 1, 50, Some(timer_proc)) };
        if id == 0 {
            let _ = unsafe { DestroyWindow(window) };
            return Err(DialogError);
        }
        ACTIVE.with(|active| {
            *active.borrow_mut() = Some(Active {
                id,
                timer_window: window.0 as usize,
                owner,
                dialog,
                cancelled,
                failed: failed.clone(),
            })
        });
        Ok(Self {
            id: Some(id),
            window,
            failed,
            _thread: std::marker::PhantomData,
        })
    }

    fn clear(&mut self) -> Result<(), DialogError> {
        let Some(id) = self.id.take() else {
            return Ok(());
        };
        let result = unsafe { KillTimer(Some(self.window), id) }.map_err(|_| DialogError);
        ACTIVE.with(|active| {
            let mut active = active.borrow_mut();
            if active.as_ref().is_some_and(|active| active.id == id) {
                #[cfg(all(feature = "file-dialog-test-source", debug_assertions))]
                if let Some(active) = active.as_ref() {
                    active.owner.fixture_dialog.store(0, Ordering::Release);
                }
                active.take();
            }
        });
        let destroyed = unsafe { DestroyWindow(self.window) }.map_err(|_| DialogError);
        result.and(destroyed)
    }

    fn finish(mut self) -> Result<(), DialogError> {
        self.clear()?;
        if self.failed.load(Ordering::Acquire) {
            return Err(DialogError);
        }
        Ok(())
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        let _ = self.clear();
    }
}

unsafe extern "system" fn timer_proc(window: HWND, _: u32, id: usize, _: u32) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let cancel = ACTIVE.with(|active| {
            let active = active.borrow();
            let active = active
                .as_ref()
                .filter(|active| active.id == id && active.timer_window == window.0 as usize)?;
            #[cfg(all(feature = "file-dialog-test-source", debug_assertions))]
            if let Ok(dialog_window) = active
                .dialog
                .cast::<IOleWindow>()
                .and_then(|window| unsafe { window.GetWindow() })
            {
                active
                    .owner
                    .fixture_dialog
                    .store(dialog_window.0 as usize, Ordering::Release);
            }
            let cancelled =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (active.cancelled)()))
                    .unwrap_or(true);
            (!active.owner.current() || cancelled)
                .then(|| (active.dialog.clone(), active.failed.clone()))
        });
        if let Some((dialog, failed)) = cancel {
            if unsafe { dialog.Close(CANCELLED) }.is_err() {
                failed.store(true, Ordering::Release);
            }
            if let Ok(window) = dialog
                .cast::<IOleWindow>()
                .and_then(|window| unsafe { window.GetWindow() })
            {
                let mut process = 0;
                if unsafe { IsWindow(Some(window)) }.as_bool()
                    && unsafe { GetWindowThreadProcessId(window, Some(&mut process)) }
                        == unsafe { GetCurrentThreadId() }
                    && process == unsafe { GetCurrentProcessId() }
                    && unsafe { GetAncestor(window, GA_ROOT) } == window
                    && unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) }
                        .is_err()
                {
                    failed.store(true, Ordering::Release);
                }
            }
        }
    }));
}

#[cfg(all(feature = "file-dialog-test-source", debug_assertions))]
pub mod fixture;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, EnumChildWindows, EnumWindows,
        GetClassNameW, GetDlgCtrlID, GetDlgItem, GetWindow, IsWindowVisible, PeekMessageW,
        PostMessageW, TranslateMessage, BM_CLICK, GW_OWNER, MSG, PM_REMOVE, WINDOW_EX_STYLE,
        WM_CLOSE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    struct Window(HWND);

    impl Window {
        fn new() -> Self {
            Self(
                unsafe {
                    CreateWindowExW(
                        WINDOW_EX_STYLE::default(),
                        w!("STATIC"),
                        w!("zabor-hybrid-file-dialog-fixture"),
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
                .unwrap(),
            )
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            if unsafe { IsWindow(Some(self.0)) }.as_bool() {
                unsafe { DestroyWindow(self.0) }.unwrap();
            }
        }
    }

    struct Host {
        owner: Arc<Owner>,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Host {
        fn new() -> Self {
            let stop = Arc::new(AtomicBool::new(false));
            let ending = stop.clone();
            let (sender, receiver) = std::sync::mpsc::channel();
            let thread = std::thread::spawn(move || {
                let window = Window::new();
                let owner = Owner::bind(window.0 .0 as usize).unwrap();
                sender.send(owner).unwrap();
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
            });
            Self {
                owner: receiver.recv_timeout(Duration::from_secs(3)).unwrap(),
                stop,
                thread: Some(thread),
            }
        }
    }

    impl Drop for Host {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            self.thread.take().unwrap().join().unwrap();
        }
    }

    fn filename_edit(dialog: HWND) -> Option<HWND> {
        unsafe extern "system" fn visit(window: HWND, parameter: LPARAM) -> windows::core::BOOL {
            let found = unsafe { &mut *(parameter.0 as *mut Option<usize>) };
            let mut class = [0_u16; 32];
            let count = unsafe { GetClassNameW(window, &mut class) };
            if count > 0
                && String::from_utf16_lossy(&class[..count as usize]) == "Edit"
                && matches!(unsafe { GetDlgCtrlID(window) }, 1001 | 1148)
            {
                *found = Some(window.0 as usize);
            }
            true.into()
        }
        let mut found = None;
        let _ = unsafe {
            EnumChildWindows(
                Some(dialog),
                Some(visit),
                LPARAM((&mut found as *mut Option<usize>) as isize),
            )
        };
        found.map(|window| HWND(window as *mut _))
    }

    fn modal(owner: usize) -> Option<usize> {
        struct Query {
            owner: usize,
            dialog: Option<usize>,
        }
        unsafe extern "system" fn visit(dialog: HWND, parameter: LPARAM) -> windows::core::BOOL {
            let query = unsafe { &mut *(parameter.0 as *mut Query) };
            if unsafe { GetWindow(dialog, GW_OWNER) }.ok() != Some(HWND(query.owner as *mut _)) {
                return true.into();
            }
            let mut process = 0;
            unsafe { GetWindowThreadProcessId(dialog, Some(&mut process)) };
            let mut class = [0_u16; 64];
            let count = unsafe { GetClassNameW(dialog, &mut class) };
            if process == unsafe { GetCurrentProcessId() }
                && count > 0
                && String::from_utf16_lossy(&class[..count as usize]) == "#32770"
                && unsafe { IsWindowVisible(dialog) }.as_bool()
            {
                query.dialog = Some(dialog.0 as usize);
            }
            true.into()
        }
        let mut query = Query {
            owner,
            dialog: None,
        };
        let _ = unsafe { EnumWindows(Some(visit), LPARAM((&mut query as *mut Query) as isize)) };
        query.dialog
    }

    #[test]
    fn actual_open_and_save_dialogs_are_parented_and_cancel_on_original_observer_or_owner_retirement(
    ) {
        for save in [false, true] {
            for destroy_owner in [false, true] {
                let host = Host::new();
                let owner = host.owner.clone();
                *owner.initial_path.lock().unwrap() = Some(
                    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap())
                        .join("Temp")
                        .join("owned-fixture.txt"),
                );
                let cancelled = Arc::new(AtomicBool::new(false));
                let cancel = cancelled.clone();
                let handle = owner.window;
                let watcher = std::thread::spawn(move || {
                    let deadline = Instant::now() + Duration::from_secs(5);
                    let seen = loop {
                        if let Some(dialog) = modal(handle) {
                            break Some(dialog);
                        }
                        if Instant::now() >= deadline {
                            break None;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    };
                    let disabled = !unsafe { IsWindowEnabled(HWND(handle as *mut _)) }.as_bool();
                    if seen.is_some() && destroy_owner {
                        unsafe {
                            PostMessageW(
                                Some(HWND(handle as *mut _)),
                                WM_CLOSE,
                                WPARAM(0),
                                LPARAM(0),
                            )
                        }
                        .unwrap();
                    } else {
                        cancel.store(true, Ordering::Release);
                    }
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while modal(handle).is_some() && Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    let fallback = modal(handle);
                    if let Some(dialog) = fallback {
                        unsafe {
                            PostMessageW(
                                Some(HWND(dialog as *mut _)),
                                WM_CLOSE,
                                WPARAM(0),
                                LPARAM(0),
                            )
                        }
                        .unwrap();
                    }
                    (seen.is_some(), disabled, fallback.is_none())
                });
                let stop: Arc<dyn Fn() -> bool + Send + Sync> =
                    Arc::new(move || cancelled.load(Ordering::Acquire));
                let start = Instant::now();
                if save {
                    assert_eq!(owner.save_file("owned-fixture.txt", stop), Ok(None));
                } else {
                    assert_eq!(owner.pick_files(stop), Ok(None));
                }
                let observed = watcher.join().unwrap();
                assert_eq!(
                    observed,
                    (true, true, true),
                    "save={save} destroy_owner={destroy_owner} (seen, disabled, dismissed_without_fallback)"
                );
                assert!(start.elapsed() < Duration::from_secs(8));
                assert_eq!(owner.current(), !destroy_owner);
                if !destroy_owner {
                    assert!(unsafe { IsWindowEnabled(owner.window()) }.as_bool());
                }
                drop(owner);
            }
        }
    }

    #[test]
    fn lost_original_window_identity_never_retags_or_removes_replacement_owner() {
        let window = Window::new();
        let original = Owner::bind(window.0 .0 as usize).unwrap();
        assert!(Owner::bind(window.0 .0 as usize).is_err());
        unsafe { RemovePropW(window.0, OWNER_PROPERTY) }.unwrap();
        let replacement = Owner::bind(window.0 .0 as usize).unwrap();
        assert!(!original.current());
        assert_eq!(original.pick_files(Arc::new(|| false)), Ok(None));
        drop(original);
        assert!(replacement.current());
        drop(replacement);
        assert!(unsafe { GetPropW(window.0, OWNER_PROPERTY) }.is_invalid());
    }

    #[test]
    fn invalid_handle_wrong_thread_and_pre_cancelled_requests_never_open_a_dialog() {
        assert!(Owner::bind(0).is_err());
        let window = Window::new();
        let handle = window.0 .0 as usize;
        assert!(std::thread::spawn(move || Owner::bind(handle).is_err())
            .join()
            .unwrap());
        let owner = Owner::bind(handle).unwrap();
        assert_eq!(owner.pick_files(Arc::new(|| true)), Ok(None));
        assert_eq!(
            owner.save_file("owned-fixture.txt", Arc::new(|| true)),
            Ok(None)
        );
        for name in ["../outside", "C:\\outside", "stream:alternate", "bad\0name"] {
            assert_eq!(owner.save_file(name, Arc::new(|| false)), Err(DialogError));
        }
        assert!(unsafe { IsWindowEnabled(window.0) }.as_bool());
    }

    #[test]
    fn actual_dialog_results_contain_only_selected_owned_sources_and_destination_without_writing_bytes(
    ) {
        let root = tempfile::Builder::new()
            .prefix("zabor-hybrid-native-dialog-")
            .tempdir()
            .unwrap();
        let source = root.path().join("owned-source.bin");
        let target = root.path().join("owned-target.bin");
        std::fs::write(&source, b"owned native dialog fixture").unwrap();
        for save in [false, true] {
            let host = Host::new();
            let owner = host.owner.clone();
            let handle = owner.window;
            let selected = if save { target.clone() } else { source.clone() };
            *owner.initial_path.lock().unwrap() = Some(selected.clone());
            let cancelled = Arc::new(AtomicBool::new(false));
            let cancel = cancelled.clone();
            let selector = std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(5);
                let dialog = loop {
                    if let Some(dialog) = modal(handle) {
                        break Some(HWND(dialog as *mut _));
                    }
                    if Instant::now() >= deadline {
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                };
                let chosen = dialog.is_some_and(|dialog| {
                    let Some(edit) = filename_edit(dialog) else {
                        return false;
                    };
                    let mut class = [0_u16; 32];
                    let count = unsafe { GetClassNameW(edit, &mut class) };
                    if count <= 0 || String::from_utf16_lossy(&class[..count as usize]) != "Edit" {
                        return false;
                    }
                    let Ok(button) = (unsafe { GetDlgItem(Some(dialog), 1) }) else {
                        return false;
                    };
                    unsafe { PostMessageW(Some(button), BM_CLICK, WPARAM(0), LPARAM(0)) }.is_ok()
                });
                if !chosen {
                    cancel.store(true, Ordering::Release);
                    return false;
                }
                let deadline = Instant::now() + Duration::from_secs(5);
                while modal(handle).is_some() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(20));
                }
                let completed = modal(handle).is_none();
                if !completed {
                    cancel.store(true, Ordering::Release);
                }
                completed
            });
            let stop: Arc<dyn Fn() -> bool + Send + Sync> =
                Arc::new(move || cancelled.load(Ordering::Acquire));
            let result = if save {
                owner
                    .save_file("owned-target.bin", stop)
                    .map(|path| path.map(|path| vec![path]))
            } else {
                owner.pick_files(stop)
            };
            assert!(selector.join().unwrap());
            assert_eq!(
                result,
                Ok(Some(vec![if save {
                    target.clone()
                } else {
                    source.clone()
                }]))
            );
            assert!(owner.current());
            assert!(unsafe { IsWindowEnabled(owner.window()) }.as_bool());
            drop(owner);
        }
        assert_eq!(
            std::fs::read(&source).unwrap(),
            b"owned native dialog fixture"
        );
        assert!(!target.exists());
        root.close().unwrap();
    }

    #[test]
    fn save_dialog_filters_extract_valid_extensions_and_skip_dotfiles() {
        assert_eq!(
            save_dialog_filters("photo.jpg"),
            (
                Some("jpg".into()),
                vec![
                    ("JPEG (*.jpg;*.jpeg)".into(), "*.jpg;*.jpeg".into()),
                    ("*.*".into(), "*.*".into()),
                ]
            )
        );
        assert_eq!(
            save_dialog_filters("pic.JPEG"),
            (
                Some("jpeg".into()),
                vec![
                    ("JPEG (*.jpg;*.jpeg)".into(), "*.jpg;*.jpeg".into()),
                    ("*.*".into(), "*.*".into()),
                ]
            )
        );
        assert_eq!(
            save_dialog_filters("archive.tar.gz"),
            (
                Some("gz".into()),
                vec![
                    ("GZ (*.gz)".into(), "*.gz".into()),
                    ("*.*".into(), "*.*".into()),
                ]
            )
        );
        assert_eq!(save_dialog_filters("README"), (None, Vec::new()));
        assert_eq!(save_dialog_filters(".env"), (None, Vec::new()));
        assert_eq!(save_dialog_filters("bad.ext!"), (None, Vec::new()));
        assert_eq!(
            save_dialog_filters("a.png"),
            (
                Some("png".into()),
                vec![
                    ("PNG (*.png)".into(), "*.png".into()),
                    ("*.*".into(), "*.*".into()),
                ]
            )
        );
    }
}
