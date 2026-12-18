#![allow(unsafe_code)]
use super::WindowContext;
use windows::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    Graphics::Gdi::{CreateFontIndirectW, DeleteObject, LOGFONTW},
    UI::{
        HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow},
        WindowsAndMessaging::{
            GWL_EXSTYLE, GWL_STYLE, GetWindowLongW, GetWindowRect, MoveWindow, SW_HIDE, SW_SHOW,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SendMessageW, SetWindowPos, ShowWindow,
            WINDOW_EX_STYLE, WINDOW_STYLE, WM_SETFONT,
        },
    },
};

pub(super) unsafe fn dpi_changed(window: HWND, message: LPARAM) {
    // SAFETY: the caller passes the suggested RECT from WM_DPICHANGED.
    unsafe {
        let rect = &*(message.0 as *const RECT);
        let _ = SetWindowPos(
            window,
            None,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

#[allow(clippy::too_many_lines)]
pub(super) fn resize(window: HWND, context: &mut WindowContext) {
    // SAFETY: all handles are controls owned by the current GUI thread.
    unsafe {
        let dpi = GetDpiForWindow(window).max(96);
        let scale = |value: i32| value * i32::try_from(dpi).unwrap_or(96) / 96;
        let pairing = context
            .state
            .pairing
            .lock()
            .is_ok_and(|value| value.is_some());
        let diagnostic = !context.diagnostic_text.is_empty();
        let status_height =
            48 + i32::try_from(context.session_rows.saturating_sub(1)).unwrap_or(0) * 18;
        let mut y = status_height + 28;
        let pair_y = y;
        if pairing {
            y += 60;
        }
        let buttons_y = y;
        y += 34;
        let devices_y = y;
        if context.devices_open {
            y += 150;
        }
        let diagnostic_y = y;
        if diagnostic {
            y += 112;
        }
        let height = scale(y + 4);
        if context.content_height == height {
            return;
        }
        context.content_height = height;
        let width = 400;
        let next_font = create_font(dpi);
        if !next_font.is_invalid() {
            SendMessageW(
                context.connection,
                WM_SETFONT,
                Some(WPARAM(next_font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
        let _ = MoveWindow(
            context.connection,
            scale(152),
            scale(buttons_y),
            scale(96),
            scale(100),
            true,
        );
        let mut combo_rect = RECT::default();
        let _ = GetWindowRect(context.connection, &raw mut combo_rect);
        let button_height = (combo_rect.bottom - combo_rect.top).max(scale(20));
        let controls = [
            (context.status, 16, 16, width, status_height, true),
            (context.pairing, 16, pair_y, width, 52, pairing),
            (context.device_toggle, 16, buttons_y, 128, 32, true),
            (context.connection, 152, buttons_y, 96, 100, true),
            (context.diagnose, 256, buttons_y, 160, 32, true),
            (
                context.label,
                16,
                devices_y,
                width,
                22,
                context.devices_open,
            ),
            (
                context.devices,
                16,
                devices_y + 24,
                width,
                76,
                context.devices_open,
            ),
            (
                context.revoke,
                16,
                devices_y + 108,
                width,
                30,
                context.devices_open,
            ),
            (context.diagnostic, 16, diagnostic_y, width, 100, diagnostic),
        ];
        for (handle, x, top, w, h, visible) in controls {
            let control_height =
                if [context.device_toggle, context.diagnose, context.revoke].contains(&handle) {
                    button_height
                } else {
                    scale(h)
                };
            let _ = MoveWindow(handle, scale(x), scale(top), scale(w), control_height, true);
            let _ = ShowWindow(handle, if visible { SW_SHOW } else { SW_HIDE });
            if !next_font.is_invalid() {
                SendMessageW(
                    handle,
                    WM_SETFONT,
                    Some(WPARAM(next_font.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
        }
        if !next_font.is_invalid() {
            let _ = DeleteObject(context.font.into());
            context.font = next_font;
        }
        let mut outer = RECT {
            right: scale(432),
            bottom: height,
            ..Default::default()
        };
        let style = WINDOW_STYLE(GetWindowLongW(window, GWL_STYLE).cast_unsigned());
        let exstyle = WINDOW_EX_STYLE(GetWindowLongW(window, GWL_EXSTYLE).cast_unsigned());
        let _ = AdjustWindowRectExForDpi(&raw mut outer, style, false, exstyle, dpi);
        let _ = SetWindowPos(
            window,
            None,
            0,
            0,
            outer.right - outer.left,
            outer.bottom - outer.top,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

fn create_font(dpi: u32) -> windows::Win32::Graphics::Gdi::HFONT {
    let mut font = LOGFONTW {
        lfHeight: -9 * i32::try_from(dpi).unwrap_or(96) / 72,
        ..Default::default()
    };
    for (target, source) in font.lfFaceName.iter_mut().zip("Segoe UI".encode_utf16()) {
        *target = source;
    }
    // SAFETY: LOGFONTW is initialized and valid for this call.
    unsafe { CreateFontIndirectW(&raw const font) }
}
