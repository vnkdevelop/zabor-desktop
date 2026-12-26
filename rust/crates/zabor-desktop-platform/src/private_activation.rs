use windows::core::w;
use windows::Win32::Foundation::{ERROR_CANCELLED, ERROR_SUCCESS};
use windows::Win32::Security::Credentials::{
    CredUIPromptForCredentialsW, CREDUI_FLAGS_ALWAYS_SHOW_UI, CREDUI_FLAGS_DO_NOT_PERSIST,
    CREDUI_FLAGS_GENERIC_CREDENTIALS, CREDUI_INFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
use zeroize::Zeroizing;

pub fn prompt() -> Result<Option<(String, Zeroizing<String>)>, &'static str> {
    let information = CREDUI_INFOW {
        cbSize: std::mem::size_of::<CREDUI_INFOW>() as u32,
        pszCaptionText: w!("ZABOR Hybrid Private — активация"),
        pszMessageText: w!("Введите private-допуск, полученный от владельца beta. Имя пользователя — канал dev или official. Пароль — секрет допуска, НЕ пароль аккаунта ZABOR. Допуск будет проверен сервером и защищён Windows для текущего пользователя."),
        ..Default::default()
    };
    let mut channel = Zeroizing::new(vec![0_u16; 514]);
    channel[..3].copy_from_slice(&[100, 101, 118]);
    let mut secret = Zeroizing::new(vec![0_u16; 4096]);
    let result = unsafe {
        CredUIPromptForCredentialsW(
            Some(&information), w!("ZABOR Hybrid Private"), None, 0, &mut channel,
            &mut secret, None,
            CREDUI_FLAGS_GENERIC_CREDENTIALS | CREDUI_FLAGS_ALWAYS_SHOW_UI | CREDUI_FLAGS_DO_NOT_PERSIST,
        )
    };
    if result == ERROR_CANCELLED { return Ok(None); }
    if result != ERROR_SUCCESS { return Err("private-client-activation-dialog-unavailable"); }
    let length = channel.iter().position(|value| *value == 0).ok_or("private-client-activation-input-invalid")?;
    let channel = String::from_utf16(&channel[..length]).map_err(|_| "private-client-activation-input-invalid")?;
    let length = secret.iter().position(|value| *value == 0).ok_or("private-client-activation-input-invalid")?;
    let secret = Zeroizing::new(String::from_utf16(&secret[..length]).map_err(|_| "private-client-activation-input-invalid")?);
    Ok(Some((channel, secret)))
}

pub fn failed() {
    unsafe {
        MessageBoxW(None,
            w!("Private-допуск не настроен. Проверьте канал, секрет допуска и подключение к серверу. Пароль аккаунта ZABOR не подходит. Существующий допуск и профили не изменены. Повторите запуск установщика; репозиторий и ручные команды не нужны."),
            w!("ZABOR Hybrid Private"), MB_OK | MB_ICONERROR);
    }
}
