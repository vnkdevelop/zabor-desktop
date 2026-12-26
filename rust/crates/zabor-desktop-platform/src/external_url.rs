use url::Url;

#[derive(Clone)]
pub struct ExternalUrl(String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error;

impl ExternalUrl {
    pub fn parse(value: &str) -> Result<Self, Error> {
        if value.is_empty() || value.len() > 2048 || value.trim() != value
            || value.chars().any(|character| character.is_control() || character == '\\') {
            return Err(Error);
        }
        let (scheme, tail) = value.split_once("://").ok_or(Error)?;
        if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
            return Err(Error);
        }
        let authority = tail.split(['/', '?', '#']).next().ok_or(Error)?;
        if authority.is_empty() || authority.contains('@') { return Err(Error); }
        let parsed = Url::parse(value).map_err(|_| Error)?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none()
            || !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(Error);
        }
        let canonical = parsed.to_string();
        if canonical.len() > 2048 { return Err(Error); }
        Ok(Self(canonical))
    }

    pub fn as_str(&self) -> &str { &self.0 }

    #[cfg(windows)]
    pub fn open(&self, owner: usize) -> Result<(), Error> {
        use windows::core::{w, PCWSTR};
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
        use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
        use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow, SW_SHOWNORMAL};
        let window = HWND(owner as *mut _);
        let mut process = 0;
        let thread = unsafe { GetWindowThreadProcessId(window, Some(&mut process)) };
        if owner == 0 || !unsafe { IsWindow(Some(window)) }.as_bool()
            || process != unsafe { GetCurrentProcessId() } || thread != unsafe { GetCurrentThreadId() } {
            return Err(Error);
        }
        let value: Vec<u16> = self.0.encode_utf16().chain(Some(0)).collect();
        let mut request = SHELLEXECUTEINFOW { cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI, hwnd: window, lpVerb: w!("open"),
            lpFile: PCWSTR(value.as_ptr()), nShow: SW_SHOWNORMAL.0, ..Default::default() };
        unsafe { ShellExecuteExW(&mut request) }.map_err(|_| Error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_links_accept_only_bounded_explicit_http_without_credentials() {
        for value in ["https://example.com", "HTTP://example.com/a?x=1&y=2#part", "https://example.com/a%20b",
            "https://example.com:8443/path", "https://[::1]/", "https://пример.рф/путь"] {
            let parsed = ExternalUrl::parse(value).unwrap();
            assert!(parsed.as_str().starts_with("http"));
            assert!(ExternalUrl::parse(parsed.as_str()).is_ok());
        }
        for value in ["", "https:example.com", "https:///example.com", "//example.com", "www.example.com",
            "file:///C:/private", "javascript:alert(1)", "data:text/plain,a", "mailto:a@example.com",
            "https://user@example.com", "https://user:password@example.com", "https://@example.com",
            " https://example.com", "https://example.com ", "https://example.com\n", "https://example.com\0",
            "https://example.com\\@other.example", "https://example.com:invalid", "https://%65xample.com@other.example"] {
            assert!(ExternalUrl::parse(value).is_err());
        }
        assert!(ExternalUrl::parse(&format!("https://example.com/{}", "a".repeat(2048))).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn missing_native_owner_cannot_launch_an_external_application() {
        assert_eq!(ExternalUrl::parse("https://example.invalid/").unwrap().open(0), Err(Error));
    }
}
