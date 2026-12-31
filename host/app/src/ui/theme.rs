//! Small native palette: flat controls, readable contrast and a dark Windows frame.
#![allow(unsafe_code)]
use super::WindowContext;
use std::cell::Cell;
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
                DwmSetWindowAttribute,
            },
            Gdi::{
                CreateSolidBrush, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DeleteObject,
                DrawFocusRect, DrawTextW, FillRect, FrameRect, GetStockObject, HBRUSH, HDC,
                InvalidateRect, SelectObject, SetBkColor, SetTextColor,
            },
        },
        UI::{
            Controls::{
                DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED, ODT_COMBOBOX, SetWindowTheme,
            },
            WindowsAndMessaging::{
                GetClientRect, GetWindowTextW, SendMessageW, WM_CTLCOLORLISTBOX, WM_GETFONT,
            },
        },
    },
    core::w,
};

#[derive(Clone, Copy)]
struct Colors {
    background: COLORREF,
    surface: COLORREF,
    foreground: COLORREF,
    muted: COLORREF,
    border: COLORREF,
}
thread_local! {
    static CURRENT: Cell<Colors> = const { Cell::new(colors(true)) };
    static CONNECTION_AVAILABLE: Cell<bool> = const { Cell::new(false) };
}
pub(super) fn connection_available(available: bool) {
    CONNECTION_AVAILABLE.set(available);
}

const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    COLORREF(r | g << 8 | b << 16)
}
const fn colors(dark: bool) -> Colors {
    if dark {
        Colors {
            background: rgb(24, 27, 31),
            surface: rgb(38, 42, 48),
            foreground: rgb(232, 235, 239),
            muted: rgb(153, 162, 175),
            border: rgb(70, 78, 89),
        }
    } else {
        Colors {
            background: rgb(247, 248, 250),
            surface: rgb(255, 255, 255),
            foreground: rgb(28, 33, 40),
            muted: rgb(100, 110, 125),
            border: rgb(198, 205, 215),
        }
    }
}
pub(super) struct Palette {
    pub dark: bool,
    background: HBRUSH,
    surface: HBRUSH,
}
impl Palette {
    pub fn new(dark: bool) -> Self {
        let value = colors(dark);
        // SAFETY: brushes are owned and deleted by this palette.
        unsafe {
            Self {
                dark,
                background: CreateSolidBrush(value.background),
                surface: CreateSolidBrush(value.surface),
            }
        }
    }
}
impl Drop for Palette {
    fn drop(&mut self) {
        // SAFETY: these brushes are no longer used when the palette is replaced or window destroyed.
        unsafe {
            let _ = DeleteObject(self.background.into());
            let _ = DeleteObject(self.surface.into());
        }
    }
}

pub(super) fn apply(window: HWND, context: &WindowContext) {
    CURRENT.set(colors(context.palette.dark));
    // SAFETY: all handles are owned by this GUI thread; DWM copies the BOOL.
    unsafe {
        let dark = i32::from(context.palette.dark);
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            4,
        );
        let colors = colors(context.palette.dark);
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_CAPTION_COLOR,
            (&raw const colors.background).cast(),
            4,
        );
        let _ = DwmSetWindowAttribute(
            window,
            DWMWA_TEXT_COLOR,
            (&raw const colors.foreground).cast(),
            4,
        );
        for handle in [context.devices, context.diagnostic] {
            let _ = SetWindowTheme(
                handle,
                if context.palette.dark {
                    w!("DarkMode_Explorer")
                } else {
                    w!("Explorer")
                },
                None,
            );
        }
        let _ = InvalidateRect(Some(window), None, true);
        for handle in [
            context.version,
            context.status,
            context.information_label,
            context.setup,
            context.theme_toggle,
            context.download,
            context.diagnose,
            context.device_toggle,
            context.revoke,
            context.connection,
            context.label,
            context.devices,
            context.diagnostic,
        ] {
            let _ = InvalidateRect(Some(handle), None, true);
        }
    }
}

pub(super) fn control_color(message: u32, wparam: WPARAM, _lparam: LPARAM) -> LRESULT {
    let value = CURRENT.get();
    // SAFETY: WM_CTLCOLOR supplies the device context for the control being painted.
    unsafe {
        let dc = HDC(wparam.0 as *mut _);
        let background = if message == WM_CTLCOLORLISTBOX {
            value.surface
        } else {
            value.background
        };
        SetTextColor(dc, value.foreground);
        SetBkColor(dc, background);
        // DC_BRUSH is system-owned; its color is specific to this HDC.
        windows::Win32::Graphics::Gdi::SetDCBrushColor(dc, background);
        LRESULT(GetStockObject(windows::Win32::Graphics::Gdi::DC_BRUSH).0 as isize)
    }
}
pub(super) fn erase(window: HWND, wparam: WPARAM) -> LRESULT {
    // SAFETY: WM_ERASEBKGND supplies a writable HDC for this window.
    unsafe {
        let mut rect = RECT::default();
        let _ = GetClientRect(window, &raw mut rect);
        let brush = CreateSolidBrush(CURRENT.get().background);
        FillRect(HDC(wparam.0 as *mut _), &raw const rect, brush);
        let _ = DeleteObject(brush.into());
        super::information::frame(window, HDC(wparam.0 as *mut _), CURRENT.get().border);
    }
    LRESULT(1)
}
#[allow(clippy::too_many_lines)]
pub(super) fn draw_button(lparam: LPARAM) -> LRESULT {
    if lparam.0 == 0 {
        return LRESULT(0);
    }
    // SAFETY: WM_DRAWITEM supplies this structure for the duration of this callback.
    unsafe {
        let item = &*(lparam.0 as *const DRAWITEMSTRUCT);
        let value = CURRENT.get();
        let selected = item.itemState.0 & ODS_SELECTED.0 != 0;
        let background = if selected {
            value.border
        } else {
            value.surface
        };
        let fill = CreateSolidBrush(background);
        let border = CreateSolidBrush(value.border);
        FillRect(item.hDC, &raw const item.rcItem, fill);
        FrameRect(item.hDC, &raw const item.rcItem, border);
        SetBkColor(item.hDC, background);
        SetTextColor(
            item.hDC,
            if item.itemState.0 & ODS_DISABLED.0 != 0 || item.CtlID as usize == super::CHECK_UPDATES
            {
                value.muted
            } else {
                value.foreground
            },
        );
        let font = SendMessageW(item.hwndItem, WM_GETFONT, None, None);
        let previous = SelectObject(
            item.hDC,
            windows::Win32::Graphics::Gdi::HGDIOBJ(font.0 as *mut _),
        );
        let icon = match item.CtlID as usize {
            super::DOWNLOAD_CLIENT => Some(super::icons::Icon::Download),
            super::DIAGNOSE => Some(super::icons::Icon::Display),
            super::SETUP_CONNECTION => Some(super::icons::Icon::Network),
            super::TOGGLE_DEVICES => Some(super::icons::Icon::Devices),
            super::CONNECTION if item.CtlType == ODT_COMBOBOX => match item.itemID {
                0 => Some(super::icons::Icon::Wifi),
                1 => Some(super::icons::Icon::Usb),
                _ => None,
            },
            super::TOGGLE_THEME => Some(if value.background == colors(true).background {
                super::icons::Icon::Sun
            } else {
                super::icons::Icon::Moon
            }),
            _ => None,
        };
        let mut rect = item.rcItem;
        if let Some(icon) = icon {
            let pixels = 20
                * i32::try_from(windows::Win32::UI::HiDpi::GetDpiForWindow(item.hwndItem).max(96))
                    .unwrap()
                / 96;
            let label = match item.CtlID as usize {
                super::DIAGNOSE => Some(crate::i18n::text("Проверка", "Test").to_owned()),
                super::SETUP_CONNECTION => Some(crate::i18n::text("Сеть", "Network").to_owned()),
                super::CONNECTION => {
                    Some(if item.itemID == 0 { "Wi-Fi" } else { "USB" }.to_owned())
                }
                super::TOGGLE_DEVICES => {
                    let mut title = [0_u16; 160];
                    let length =
                        usize::try_from(GetWindowTextW(item.hwndItem, &mut title)).unwrap_or(0);
                    Some(String::from_utf16_lossy(&title[..length]))
                }
                _ => None,
            };
            let color = if item.itemState.0 & ODS_DISABLED.0 != 0 {
                value.muted
            } else {
                value.foreground
            };
            if let Some(title) = label {
                super::icons::labeled(item.hDC, rect, icon, color, pixels, &title);
            } else {
                super::icons::paint(item.hDC, rect, icon, color, pixels);
            }
        } else {
            let mut title = [0_u16; 160];
            let combo = item.CtlType == ODT_COMBOBOX;
            let count = if combo {
                let label = if item.itemID == 0 {
                    "Wi-Fi"
                } else if item.itemID == 1 {
                    "USB"
                } else {
                    ""
                };
                let count = label.encode_utf16().count();
                for (to, from) in title.iter_mut().zip(label.encode_utf16()) {
                    *to = from;
                }
                count
            } else {
                usize::try_from(GetWindowTextW(item.hwndItem, &mut title)).unwrap_or(0)
            };

            if combo {
                rect.left += 8;
            }
            DrawTextW(
                item.hDC,
                &mut title[..count],
                &raw mut rect,
                (if combo { DT_LEFT } else { DT_CENTER }) | DT_VCENTER | DT_SINGLELINE,
            );
        }
        if item.itemState.0 & ODS_FOCUS.0 != 0 {
            rect = item.rcItem;
            rect.left += 3;
            rect.top += 3;
            rect.right -= 3;
            rect.bottom -= 3;
            let _ = DrawFocusRect(item.hDC, &raw const rect);
        }
        SelectObject(item.hDC, previous);
        let _ = DeleteObject(fill.into());
        let _ = DeleteObject(border.into());
    }
    LRESULT(1)
}

pub(super) fn measure_combo(window: HWND, lparam: LPARAM) -> LRESULT {
    if lparam.0 == 0 {
        return LRESULT(0);
    }
    unsafe {
        let item = &mut *(lparam.0 as *mut windows::Win32::UI::Controls::MEASUREITEMSTRUCT);
        if item.CtlType == ODT_COMBOBOX {
            item.itemHeight = 24 * windows::Win32::UI::HiDpi::GetDpiForWindow(window).max(96) / 96;
            return LRESULT(1);
        }
    }
    LRESULT(0)
}

pub(super) fn subclass_combo(control: HWND) -> std::io::Result<()> {
    // Keep the Windows combo's keyboard, accessibility and popup behaviour, while
    // painting the whole collapsed field ourselves (including its native arrow area).
    unsafe {
        SetWindowTheme(control, w!(""), w!("")).map_err(std::io::Error::other)?;
        if !windows::Win32::UI::Shell::SetWindowSubclass(control, Some(combo_proc), 1, 0).as_bool()
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

unsafe extern "system" fn combo_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    use windows::Win32::{
        Graphics::Gdi::{BeginPaint, EndPaint, PAINTSTRUCT},
        UI::{
            Shell::{DefSubclassProc, RemoveWindowSubclass},
            WindowsAndMessaging::{
                WM_CTLCOLORLISTBOX, WM_ERASEBKGND, WM_NCDESTROY, WM_PAINT, WM_PRINTCLIENT,
            },
        },
    };
    unsafe {
        match message {
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &raw mut paint);
                paint_combo(window, dc);
                let _ = EndPaint(window, &raw const paint);
                LRESULT(0)
            }
            WM_PRINTCLIENT => {
                paint_combo(window, HDC(wparam.0 as *mut _));
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_CTLCOLORLISTBOX => control_color(message, wparam, lparam),
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(window, Some(combo_proc), id);
                DefSubclassProc(window, message, wparam, lparam)
            }
            _ => DefSubclassProc(window, message, wparam, lparam),
        }
    }
}

fn paint_combo(window: HWND, dc: HDC) {
    use windows::Win32::UI::{
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{GetFocus, IsWindowEnabled},
    };
    unsafe {
        let value = CURRENT.get();
        let mut rect = RECT::default();
        let _ = GetClientRect(window, &raw mut rect);
        let fill = CreateSolidBrush(value.surface);
        let border = CreateSolidBrush(value.border);
        FillRect(dc, &raw const rect, fill);
        FrameRect(dc, &raw const rect, border);
        SetBkColor(dc, value.surface);
        SetTextColor(
            dc,
            if IsWindowEnabled(window).as_bool() {
                value.foreground
            } else {
                value.muted
            },
        );
        let font = SendMessageW(window, WM_GETFONT, None, None);
        let old_font = SelectObject(dc, windows::Win32::Graphics::Gdi::HGDIOBJ(font.0 as *mut _));
        let mut title = [0_u16; 32];
        let count = usize::try_from(GetWindowTextW(window, &mut title)).unwrap_or(0);
        let dpi = i32::try_from(GetDpiForWindow(window).max(96)).unwrap_or(96);
        let scale = |v| v * dpi / 96;
        let pixels = scale(20);
        let color = if IsWindowEnabled(window).as_bool() {
            value.foreground
        } else {
            value.muted
        };
        let selected = SendMessageW(
            window,
            windows::Win32::UI::WindowsAndMessaging::CB_GETCURSEL,
            None,
            None,
        )
        .0;
        let icon = if selected == 1 {
            super::icons::Icon::Usb
        } else if CONNECTION_AVAILABLE.get() {
            super::icons::Icon::Wifi
        } else {
            super::icons::Icon::WifiOff
        };
        let mut label_rect = rect;
        label_rect.right -= scale(26);
        super::icons::labeled(
            dc,
            label_rect,
            icon,
            color,
            pixels,
            &String::from_utf16_lossy(&title[..count]),
        );
        let mut arrow = rect;
        arrow.left = rect.right - scale(26);
        arrow.right = rect.right - scale(4);
        super::icons::paint(dc, arrow, super::icons::Icon::ChevronDown, color, pixels);
        SelectObject(dc, old_font);
        if GetFocus() == window {
            let mut focus = rect;
            focus.left += 3;
            focus.top += 3;
            focus.right -= 3;
            focus.bottom -= 3;
            let _ = DrawFocusRect(dc, &raw const focus);
        }
        let _ = DeleteObject(fill.into());
        let _ = DeleteObject(border.into());
    }
}
