#![allow(unsafe_code)]
use super::WindowContext;
use windows::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    Graphics::Gdi::{CreateFontIndirectW, DeleteObject, InvalidateRect, LOGFONTW},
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
        let status_height =
            text_height(window, context.font, &context.status_text, scale(320), dpi).max(90);
        let information_y = 16 + status_height + 12;
        let base_height = (information_y + 230).max(348);
        let devices_y = base_height;
        let height = scale(base_height + if context.devices_open { 168 } else { 0 });
        if context.content_height == height {
            return;
        }
        context.content_height = height;
        let next_font = create_font(dpi);
        // Both the list rows and collapsed field must follow DPI and button height.
        SendMessageW(
            context.connection,
            windows::Win32::UI::WindowsAndMessaging::CB_SETITEMHEIGHT,
            Some(WPARAM(usize::MAX)),
            Some(LPARAM(scale(24) as isize)),
        );
        SendMessageW(
            context.connection,
            windows::Win32::UI::WindowsAndMessaging::CB_SETITEMHEIGHT,
            Some(WPARAM(0)),
            Some(LPARAM(scale(24) as isize)),
        );
        let controls = [
            (context.download, 364, 16, 56, 30, true),
            (context.theme_toggle, 428, 16, 56, 30, true),
            (context.version, 364, 54, 120, 30, true),
            (context.status, 16, 16, 336, status_height, true),
            (context.information_label, 16, information_y, 336, 20, true),
            (
                context.diagnostic,
                17,
                information_y + 25,
                334,
                base_height - information_y - 42,
                true,
            ),
            (context.connection, 364, base_height - 84, 120, 160, true),
            (context.setup, 364, base_height - 122, 120, 30, true),
            (context.device_toggle, 364, base_height - 46, 120, 30, true),
            (context.diagnose, 364, base_height - 160, 120, 30, true),
            (context.label, 16, devices_y, 468, 22, context.devices_open),
            (
                context.devices,
                16,
                devices_y + 26,
                468,
                78,
                context.devices_open,
            ),
            (
                context.revoke,
                16,
                devices_y + 116,
                468,
                30,
                context.devices_open,
            ),
        ];
        // Force one identical control height, including the collapsed combo box.
        for (handle, x, top, w, h, visible) in controls {
            let _ = MoveWindow(handle, scale(x), scale(top), scale(w), scale(h), true);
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
        let mut combo_rect = RECT::default();
        let _ = GetWindowRect(context.connection, &raw mut combo_rect);
        let button_height = (combo_rect.bottom - combo_rect.top).max(scale(24));
        for (handle, x, top, w) in [
            (context.download, 364, 16, 56),
            (context.theme_toggle, 428, 16, 56),
            (context.version, 364, 54, 120),
            (context.diagnose, 364, base_height - 160, 120),
            (context.setup, 364, base_height - 122, 120),
            (context.device_toggle, 364, base_height - 46, 120),
            (context.revoke, 16, devices_y + 116, 468),
        ] {
            let _ = MoveWindow(handle, scale(x), scale(top), scale(w), button_height, true);
        }
        let mut format = RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(
            context.diagnostic,
            &raw mut format,
        );
        format.left += scale(8);
        format.top += scale(6);
        format.right -= scale(8);
        format.bottom -= scale(6);
        SendMessageW(
            context.diagnostic,
            windows::Win32::UI::Controls::EM_SETRECT,
            None,
            Some(LPARAM((&raw const format) as isize)),
        );
        if !next_font.is_invalid() {
            let _ = DeleteObject(context.font.into());
            context.font = next_font;
            context.information_style_dark = None;
        }
        let mut outer = RECT {
            right: scale(500),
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
        // Moving children only invalidates their uncovered regions. The information
        // frame belongs to the parent, so repaint it after all final bounds are set.
        let _ = InvalidateRect(Some(window), None, true);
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

fn text_height(
    window: HWND,
    font: windows::Win32::Graphics::Gdi::HFONT,
    value: &str,
    width: i32,
    dpi: u32,
) -> i32 {
    use windows::Win32::Graphics::Gdi::{
        DEFAULT_GUI_FONT, DT_CALCRECT, DT_NOPREFIX, DT_WORDBREAK, DrawTextW, GetDC, GetStockObject,
        ReleaseDC, SelectObject,
    };
    if value.is_empty() {
        return 16;
    }
    // SAFETY: the HDC is borrowed and released on the same thread, and the original font is restored.
    unsafe {
        let dc = GetDC(Some(window));
        let object = if font.is_invalid() {
            GetStockObject(DEFAULT_GUI_FONT)
        } else {
            font.into()
        };
        let old = SelectObject(dc, object);
        let mut rect = RECT {
            right: width,
            ..Default::default()
        };
        let mut text: Vec<u16> = value.encode_utf16().collect();
        DrawTextW(
            dc,
            &mut text,
            &raw mut rect,
            DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX,
        );
        SelectObject(dc, old);
        ReleaseDC(Some(window), dc);
        (rect.bottom * 96 + i32::try_from(dpi).unwrap_or(96) - 1) / i32::try_from(dpi).unwrap_or(96)
            + 16
    }
}
