use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::*;

fn value_wide(name: &str) -> windows::core::Result<Vec<u16>> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
            0x80070057_u32 as i32,
        )));
    }
    Ok(name.encode_utf16().chain(Some(0)).collect())
}

pub fn command(name: &str) -> windows::core::Result<Option<String>> {
    let value = value_wide(name)?;
    let mut buffer = [0_u16; 4096];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    result.ok()?;
    let end = buffer
        .iter()
        .position(|value| *value == 0)
        .unwrap_or(buffer.len());
    String::from_utf16(&buffer[..end]).map(Some).map_err(|_| {
        windows::core::Error::from_hresult(windows::core::HRESULT(0x8007000d_u32 as i32))
    })
}

pub fn configure(name: &str, command: Option<&str>) -> windows::core::Result<()> {
    let value = value_wide(name)?;
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let result = match command {
        Some(command) => {
            if command.contains('\0') {
                return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                    0x80070057_u32 as i32,
                )));
            }
            let data: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key,
                    PCWSTR(value.as_ptr()),
                    REG_SZ.0,
                    Some(data.as_ptr().cast()),
                    (data.len() * 2) as u32,
                )
            }
        }
        None => unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, PCWSTR(value.as_ptr())) },
    };
    if command.is_none() && result == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        result.ok()
    }
}

pub fn compare_exchange(name: &str, expected: Option<&str>, replacement: Option<&str>) -> windows::core::Result<bool> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Storage::FileSystem::{CommitTransaction, CreateTransaction, RollbackTransaction};

    struct Transaction { handle: HANDLE, committed: bool }
    impl Drop for Transaction {
        fn drop(&mut self) {
            unsafe {
                if !self.committed { let _ = RollbackTransaction(self.handle); }
                let _ = CloseHandle(self.handle);
            }
        }
    }
    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) { unsafe { let _ = RegCloseKey(self.0); } }
    }

    let value = value_wide(name)?;
    if replacement.is_some_and(|value| value.contains('\0')) {
        return Err(windows::core::Error::from_hresult(windows::core::HRESULT(0x80070057_u32 as i32)));
    }
    let mut transaction = Transaction {
        handle: unsafe { CreateTransaction(std::ptr::null_mut(), std::ptr::null_mut(), 0, 0, 0, 0, PCWSTR::null()) }?,
        committed: false,
    };
    let mut handle = HKEY::default();
    unsafe {
        RegCreateKeyTransactedW(HKEY_CURRENT_USER, w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"), None,
            PCWSTR::null(), REG_OPTION_NON_VOLATILE, KEY_QUERY_VALUE | KEY_SET_VALUE, None,
            &mut handle, None, transaction.handle, None).ok()?;
    }
    let key = Key(handle);
    let mut buffer = [0_u16; 4096];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    let read = unsafe { RegGetValueW(key.0, PCWSTR::null(), PCWSTR(value.as_ptr()), RRF_RT_REG_SZ, None, Some(buffer.as_mut_ptr().cast()), Some(&mut bytes)) };
    let stored = if read == ERROR_FILE_NOT_FOUND { None } else {
        read.ok()?;
        let end = buffer.iter().position(|value| *value == 0).unwrap_or(buffer.len());
        Some(String::from_utf16(&buffer[..end]).map_err(|_| windows::core::Error::from_hresult(windows::core::HRESULT(0x8007000d_u32 as i32)))?)
    };
    if stored.as_deref() != expected { return Ok(false); }
    match replacement {
        Some(replacement) => {
            let data: Vec<u16> = replacement.encode_utf16().chain(Some(0)).collect();
            unsafe { RegSetValueExW(key.0, PCWSTR(value.as_ptr()), None, REG_SZ, Some(std::slice::from_raw_parts(data.as_ptr().cast(), data.len() * 2))).ok()?; }
        }
        None if stored.is_some() => unsafe { RegDeleteValueW(key.0, PCWSTR(value.as_ptr())).ok()?; },
        None => {}
    }
    drop(key);
    unsafe { CommitTransaction(transaction.handle) }?;
    transaction.committed = true;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_names_fail_before_any_registry_access_or_transaction() {
        for name in ["", "../Run", "name\\other", "bad name", "ключ", &"x".repeat(65)] {
            assert!(command(name).is_err());
            assert!(configure(name, None).is_err());
            assert!(compare_exchange(name, None, None).is_err());
        }
    }

    #[test]
    fn embedded_nul_is_rejected_before_any_registry_write_or_transaction() {
        assert!(configure("zabor-hybrid-private", Some("invalid\0command")).is_err());
        assert!(compare_exchange("zabor-hybrid-private", None, Some("invalid\0command")).is_err());
    }
}
