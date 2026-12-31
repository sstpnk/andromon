//! DPI-independent toolbar glyphs with ordinary native button accessibility.
#![allow(unsafe_code)]
use std::io;
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, RECT},
        Graphics::Gdi::HDC,
        UI::{
            Controls::{
                ICC_WIN95_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, TOOLTIPS_CLASSW,
                TTF_IDISHWND, TTF_SUBCLASS, TTM_ADDTOOLW, TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW,
            },
            WindowsAndMessaging::{
                CreateWindowExW, SendMessageW, WINDOW_STYLE, WS_EX_NOACTIVATE, WS_EX_TOPMOST,
                WS_POPUP,
            },
        },
    },
    core::w,
};

mod bitmap;

#[derive(Clone, Copy)]
#[repr(u8)]
pub(super) enum Icon {
    Download,
    Sun,
    Moon,
    Display,
    Network,
    Wifi,
    WifiOff,
    Usb,
    Devices,
    ChevronDown,
}

pub(super) fn tooltips(
    window: HWND,
    download: HWND,
    theme: HWND,
    diagnose: HWND,
    setup: HWND,
    version: HWND,
) -> io::Result<()> {
    // SAFETY: the owner destroys the tooltip window; all text has static lifetime.
    unsafe {
        let init = INITCOMMONCONTROLSEX {
            dwSize: u32::try_from(std::mem::size_of::<INITCOMMONCONTROLSEX>()).unwrap(),
            dwICC: ICC_WIN95_CLASSES,
        };
        if !InitCommonControlsEx(&raw const init).as_bool() {
            return Err(io::Error::last_os_error());
        }
        let tip = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            TOOLTIPS_CLASSW,
            None,
            WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX),
            0,
            0,
            0,
            0,
            Some(window),
            None,
            None,
            None,
        )
        .map_err(io::Error::other)?;
        let labels = if crate::i18n::text("ru", "en") == "ru" {
            [
                w!("Скачать Android-клиент"),
                w!("Светлая / тёмная тема"),
                w!("Проверить экран и кодирование без планшета"),
                w!("Настройки подключения и правила брандмауэра"),
                w!("Проверить новую версию на GitHub"),
            ]
        } else {
            [
                w!("Download Android client"),
                w!("Light / dark theme"),
                w!("Test display and encoder without a tablet"),
                w!("Connection settings and firewall rules"),
                w!("Check for a newer version on GitHub"),
            ]
        };
        for (control, title) in [download, theme, diagnose, setup, version]
            .into_iter()
            .zip(labels)
        {
            let tool = TTTOOLINFOW {
                cbSize: u32::try_from(std::mem::size_of::<TTTOOLINFOW>()).unwrap(),
                uFlags: TTF_IDISHWND | TTF_SUBCLASS,
                hwnd: window,
                uId: control.0 as usize,
                lpszText: windows::core::PWSTR(title.as_ptr().cast_mut()),
                ..Default::default()
            };
            if SendMessageW(
                tip,
                TTM_ADDTOOLW,
                None,
                Some(LPARAM((&raw const tool) as isize)),
            )
            .0 == 0
            {
                return Err(io::Error::other("could not register toolbar tooltip"));
            }
        }
    }
    Ok(())
}

pub(super) fn paint(dc: HDC, rect: RECT, icon: Icon, foreground: COLORREF, pixels: i32) {
    bitmap::paint(dc, rect, icon, foreground, pixels);
}

pub(super) fn labeled(
    dc: HDC,
    mut rect: RECT,
    icon: Icon,
    foreground: COLORREF,
    pixels: i32,
    title: &str,
) {
    use windows::Win32::Graphics::Gdi::{
        DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DrawTextW,
    };
    let mut image = rect;
    image.left += pixels * 8 / 20;
    image.right = image.left + pixels;
    paint(dc, image, icon, foreground, pixels);
    if title.is_empty() {
        return;
    }
    rect.left = image.right + pixels * 6 / 20;
    rect.right -= pixels * 4 / 20;
    let mut title: Vec<u16> = title.encode_utf16().collect();
    // SAFETY: the title buffer and rectangle remain valid through this synchronous draw call.
    unsafe {
        DrawTextW(
            dc,
            &mut title,
            &raw mut rect,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
    }
}
