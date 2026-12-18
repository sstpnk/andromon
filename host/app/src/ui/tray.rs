#![allow(unsafe_code)]
use std::io;
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, WPARAM},
        UI::WindowsAndMessaging::{
            AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, MF_CHECKED, MF_STRING,
            PostMessageW, SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
            WM_APP, WM_CLOSE,
        },
    },
    core::PCWSTR,
};

pub(super) fn menu(window: HWND) -> io::Result<()> {
    // SAFETY: the popup menu and its strings are owned by this GUI thread.
    unsafe {
        let menu = CreatePopupMenu().map_err(io::Error::other)?;
        let result = (|| {
            let open: Vec<u16> = super::text("Открыть", "Open")
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let exit: Vec<u16> = super::text("Выход", "Exit")
                .encode_utf16()
                .chain(Some(0))
                .collect();
            AppendMenuW(menu, MF_STRING, 1, PCWSTR(open.as_ptr())).map_err(io::Error::other)?;
            let logging: Vec<u16> = super::text("Диагностические журналы", "Diagnostic logging")
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let flags = if andromon_log::enabled() {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            AppendMenuW(menu, flags, 3, PCWSTR(logging.as_ptr())).map_err(io::Error::other)?;
            AppendMenuW(menu, MF_STRING, 2, PCWSTR(exit.as_ptr())).map_err(io::Error::other)?;
            let mut cursor = POINT::default();
            GetCursorPos(&raw mut cursor).map_err(io::Error::other)?;
            let _ = SetForegroundWindow(window);
            let command = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                cursor.x,
                cursor.y,
                Some(0),
                window,
                None,
            )
            .0;
            match command {
                1 => PostMessageW(Some(window), WM_APP + 2, WPARAM(0), LPARAM(0))
                    .map_err(io::Error::other)?,
                2 => PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0))
                    .map_err(io::Error::other)?,
                3 => PostMessageW(Some(window), WM_APP + 4, WPARAM(0), LPARAM(0))
                    .map_err(io::Error::other)?,
                _ => {}
            }
            Ok(())
        })();
        let _ = DestroyMenu(menu);
        result
    }
}
