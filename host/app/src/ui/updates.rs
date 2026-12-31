//! On-demand release lookup; downloads always stay on the fixed GitHub page.
#![allow(unsafe_code)]
use super::{HWND, Ordering, text};
use std::{
    ffi::c_void,
    sync::{Mutex, atomic::AtomicBool},
    time::Instant,
};
use windows::{
    Win32::{
        Networking::WinHttp::{
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
            WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
            WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
            WinHttpSendRequest, WinHttpSetTimeouts,
        },
        UI::WindowsAndMessaging::{
            GetDlgItem, IDYES, MB_ICONINFORMATION, MB_OK, MB_YESNO, MessageBoxW, PostMessageW,
            WM_APP,
        },
    },
    core::{HSTRING, PCWSTR, w},
};

static CHECKING: AtomicBool = AtomicBool::new(false);
static RESULT: Mutex<Option<Result<String, String>>> = Mutex::new(None);
struct Internet(*mut c_void);
impl Internet {
    fn new(handle: *mut c_void) -> Result<Self, String> {
        if handle.is_null() {
            Err(std::io::Error::last_os_error().to_string())
        } else {
            Ok(Self(handle))
        }
    }
}
impl Drop for Internet {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns each WinHTTP handle once.
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

pub(super) fn label() -> String {
    format!(
        "{}{}",
        text("Версия v", "Version v"),
        env!("CARGO_PKG_VERSION")
    )
}

pub(super) fn check(window: HWND) {
    if CHECKING.swap(true, Ordering::AcqRel) {
        return;
    }
    // SAFETY: this is a native child button owned by the current UI thread.
    unsafe {
        if let Ok(button) = GetDlgItem(Some(window), i32::try_from(super::CHECK_UPDATES).unwrap()) {
            super::set_text(button, text("Проверка…", "Checking…"));
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(button, false);
        }
    }
    let handle = window.0 as isize;
    std::thread::spawn(move || {
        let result = latest();
        if let Ok(mut pending) = RESULT.lock() {
            *pending = Some(result);
        }
        CHECKING.store(false, Ordering::Release);
        // SAFETY: posting to a closed window simply fails; no borrowed UI data crosses threads.
        unsafe {
            let _ = PostMessageW(
                Some(HWND(handle as *mut _)),
                WM_APP + 5,
                super::WPARAM(0),
                super::LPARAM(0),
            );
        }
    });
}

pub(super) fn show(window: HWND) {
    // SAFETY: result notifications are dispatched on the owning UI thread.
    unsafe {
        if let Ok(button) = GetDlgItem(Some(window), i32::try_from(super::CHECK_UPDATES).unwrap()) {
            super::set_text(button, &label());
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(button, true);
        }
    }
    let Some(result) = RESULT.lock().ok().and_then(|mut value| value.take()) else {
        return;
    };
    let (message, newer) = match result {
        Ok(version) if is_newer(&version, env!("CARGO_PKG_VERSION")) => (
            format!(
                "{} {version}.\r\n\r\n{}",
                text("Доступна новая версия", "A new version is available"),
                text(
                    "Открыть GitHub для скачивания?",
                    "Open GitHub to download it?"
                )
            ),
            true,
        ),
        Ok(_) => (
            format!(
                "{} {}.",
                text(
                    "Установлена актуальная версия",
                    "The installed version is up to date:"
                ),
                env!("CARGO_PKG_VERSION")
            ),
            false,
        ),
        Err(error) => (
            format!(
                "{}\r\n\r\n{error}",
                text(
                    "Не удалось проверить обновления.",
                    "Could not check for updates."
                )
            ),
            false,
        ),
    };
    let wide: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
    // SAFETY: all message text lives through the synchronous modal call.
    let answer = unsafe {
        MessageBoxW(
            Some(window),
            PCWSTR(wide.as_ptr()),
            w!("Andromon · GitHub"),
            MB_ICONINFORMATION | if newer { MB_YESNO } else { MB_OK },
        )
    };
    if newer && answer == IDYES {
        super::download_client(window);
    }
}

fn latest() -> Result<String, String> {
    // SAFETY: fixed HTTPS endpoint; Windows performs ordinary certificate validation.
    unsafe {
        let session = Internet::new(WinHttpOpen(
            &HSTRING::from(format!("Andromon Host/{}", env!("CARGO_PKG_VERSION"))),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 3000, 5000, 5000, 5000).map_err(|e| e.to_string())?;
        let connection = Internet::new(WinHttpConnect(session.0, w!("api.github.com"), 443, 0))?;
        let request = Internet::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            w!("/repos/sstpnk/andromon/releases/latest"),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        let headers: Vec<u16> =
            "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n"
                .encode_utf16()
                .collect();
        WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0).map_err(|e| e.to_string())?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|e| e.to_string())?;
        let mut status = 0_u32;
        let mut size = 4;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status).cast()),
            &raw mut size,
            std::ptr::null_mut(),
        )
        .map_err(|e| e.to_string())?;
        if status != 200 {
            return Err(format!(
                "GitHub HTTP {status}. {}",
                text(
                    "Проверьте доступность репозитория и повторите позже.",
                    "Check repository availability and try again later."
                )
            ));
        }
        let start = Instant::now();
        let mut bytes = Vec::new();
        loop {
            let mut chunk = [0_u8; 8192];
            let mut read = 0;
            WinHttpReadData(request.0, chunk.as_mut_ptr().cast(), 8192, &raw mut read)
                .map_err(|e| e.to_string())?;
            if read == 0 {
                break;
            }
            if bytes.len() + read as usize > 256 * 1024 || start.elapsed().as_secs() > 15 {
                return Err("GitHub response exceeds the lookup limit".into());
            }
            bytes.extend_from_slice(&chunk[..read as usize]);
        }
        release_version(&bytes)
    }
}

fn release_version(bytes: &[u8]) -> Result<String, String> {
    #[derive(serde::Deserialize)]
    struct Release {
        tag_name: String,
        draft: bool,
        prerelease: bool,
    }
    let release: Release = serde_json::from_slice(bytes)
        .map_err(|_| "GitHub returned an invalid release".to_owned())?;
    if release.draft || release.prerelease || version(&release.tag_name).is_none() {
        return Err("GitHub did not return a stable version".into());
    }
    Ok(release.tag_name.trim_start_matches('v').to_owned())
}
fn version(value: &str) -> Option<[u32; 3]> {
    if value.len() > 32 {
        return None;
    }
    let parts: Vec<_> = value
        .strip_prefix('v')
        .unwrap_or(value)
        .split('.')
        .collect();
    if parts.len() != 3 {
        return None;
    }
    let mut result = [0; 3];
    for (number, part) in result.iter_mut().zip(parts) {
        if part.is_empty() || !part.bytes().all(|v| v.is_ascii_digit()) {
            return None;
        }
        *number = part.parse().ok()?;
    }
    Some(result)
}
fn is_newer(latest: &str, current: &str) -> bool {
    matches!((version(latest), version(current)), (Some(a), Some(b)) if a > b)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_versions_compare_numerically_and_reject_unexpected_tags() {
        assert!(is_newer("v0.10.0", "0.9.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(version("0.2.0-beta").is_none());
        assert!(version("https://example.com").is_none());
        assert!(
            release_version(br#"{"tag_name":"v0.2.0","draft":true,"prerelease":false}"#).is_err()
        );
        assert_eq!(
            release_version(br#"{"tag_name":"v0.2.0","draft":false,"prerelease":false}"#).unwrap(),
            "0.2.0"
        );
    }
}
