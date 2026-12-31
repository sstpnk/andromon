//! Read-only connection information with prominent inline pairing details.
#![allow(unsafe_code)]
use super::{WindowContext, child, set_text};
use std::{io, mem::size_of};
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, POINT, RECT, WPARAM},
        Graphics::Gdi::{ClientToScreen, CreateSolidBrush, DeleteObject, FrameRect, HDC},
        System::LibraryLoader::LoadLibraryW,
        UI::{
            Controls::RichEdit::{
                CFE_BOLD, CFE_EFFECTS, CFM_BOLD, CFM_COLOR, CFM_FACE, CFM_SIZE, CHARFORMATW,
                CHARRANGE, EM_EXSETSEL, EM_SETBKGNDCOLOR, EM_SETCHARFORMAT, SCF_ALL, SCF_SELECTION,
            },
            WindowsAndMessaging::{
                ES_MULTILINE, ES_READONLY, GetDlgItem, GetWindowRect, SendMessageW, WINDOW_STYLE,
                WS_TABSTOP, WS_VSCROLL,
            },
        },
    },
    core::w,
};

pub(super) fn create(window: HWND) -> io::Result<HWND> {
    // SAFETY: the OS rich-edit module is retained for this process's lifetime.
    unsafe { LoadLibraryW(w!("Msftedit.dll")) }.map_err(io::Error::other)?;
    child(
        window,
        w!("RICHEDIT50W"),
        "",
        WS_VSCROLL | WS_TABSTOP | WINDOW_STYLE((ES_MULTILINE | ES_READONLY) as u32),
        [16, 150, 336, 160],
        super::DIAGNOSTIC_RESULT,
    )
}

pub(super) fn frame(window: HWND, dc: HDC, border: COLORREF) {
    // SAFETY: the parent owns the information control and the borrowed paint DC.
    unsafe {
        let Ok(control) = GetDlgItem(
            Some(window),
            i32::try_from(super::DIAGNOSTIC_RESULT).unwrap(),
        ) else {
            return;
        };
        let mut origin = POINT::default();
        let mut rect = RECT::default();
        if !ClientToScreen(window, &raw mut origin).as_bool()
            || GetWindowRect(control, &raw mut rect).is_err()
        {
            return;
        }
        let inset = i32::try_from(windows::Win32::UI::HiDpi::GetDpiForWindow(window).max(96) / 96)
            .unwrap_or(1);
        rect.left -= origin.x + inset;
        rect.right -= origin.x - inset;
        rect.top -= origin.y + inset;
        rect.bottom -= origin.y - inset;
        let brush = CreateSolidBrush(border);
        for _ in 0..inset {
            FrameRect(dc, &raw const rect, brush);
            rect.left += 1;
            rect.top += 1;
            rect.right -= 1;
            rect.bottom -= 1;
        }
        let _ = DeleteObject(brush.into());
    }
}

fn color(value: u32) -> COLORREF {
    COLORREF((value >> 16) | (value & 0xff00) | ((value & 255) << 16))
}
pub(super) fn update(context: &mut WindowContext, pairing: Option<&str>, body: &str) {
    let text = pairing.map_or_else(
        || body.to_owned(),
        |pairing| format!("{pairing}\r\n\r\n{body}"),
    );
    let dark = context.palette.dark;
    if context.information_text == text && context.information_style_dark == Some(dark) {
        return;
    }
    context.information_text = text;
    context.information_style_dark = Some(dark);
    set_text(context.diagnostic, &context.information_text);
    // SAFETY: all messages are synchronous; structures stay alive through the calls.
    unsafe {
        SendMessageW(
            context.diagnostic,
            EM_SETBKGNDCOLOR,
            None,
            Some(LPARAM(
                isize::try_from(color(if dark { 0x18_1b_1f } else { 0xf7_f8_fa }).0).unwrap(),
            )),
        );
        let base = formatting(if dark { 0xe8_eb_ef } else { 0x1c_21_28 }, 180, false);
        SendMessageW(
            context.diagnostic,
            EM_SETCHARFORMAT,
            Some(WPARAM(SCF_ALL as usize)),
            Some(LPARAM((&raw const base) as isize)),
        );
        if let Some(pairing) = pairing {
            // Rich Edit indexes CRLF paragraphs as one UTF-16 character.
            let normalized = pairing.replace("\r\n", "\r");
            let device = normalized
                .split('\r')
                .next()
                .unwrap_or("")
                .encode_utf16()
                .count();
            let end = normalized.encode_utf16().count();
            let accent = if dark { 0x7d_d3_fc } else { 0x07_57_a6 };
            range(
                context.diagnostic,
                0,
                device,
                &formatting(accent, 210, true),
            );
            range(
                context.diagnostic,
                device + 1,
                end,
                &formatting(accent, 330, true),
            );
        }
        let selection = CHARRANGE { cpMin: 0, cpMax: 0 };
        SendMessageW(
            context.diagnostic,
            EM_EXSETSEL,
            None,
            Some(LPARAM((&raw const selection) as isize)),
        );
    }
}

fn formatting(rgb: u32, height: i32, bold: bool) -> CHARFORMATW {
    let mut format = CHARFORMATW {
        cbSize: u32::try_from(size_of::<CHARFORMATW>()).unwrap(),
        dwMask: CFM_BOLD | CFM_COLOR | CFM_SIZE | CFM_FACE,
        dwEffects: if bold {
            CFE_BOLD
        } else {
            CFE_EFFECTS::default()
        },
        yHeight: height,
        crTextColor: color(rgb),
        ..Default::default()
    };
    for (out, ch) in format.szFaceName.iter_mut().zip("Segoe UI".encode_utf16()) {
        *out = ch;
    }
    format
}
unsafe fn range(window: HWND, start: usize, end: usize, format: &CHARFORMATW) {
    let selection = CHARRANGE {
        cpMin: i32::try_from(start).unwrap_or(i32::MAX),
        cpMax: i32::try_from(end).unwrap_or(i32::MAX),
    };
    // SAFETY: the read-only text range is bounded by the current pairing prefix.
    unsafe {
        SendMessageW(
            window,
            EM_EXSETSEL,
            None,
            Some(LPARAM((&raw const selection) as isize)),
        );
        SendMessageW(
            window,
            EM_SETCHARFORMAT,
            Some(WPARAM(SCF_SELECTION as usize)),
            Some(LPARAM(std::ptr::from_ref(format) as isize)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{Arc, atomic::Ordering},
        time::{Duration, Instant},
    };
    use windows::Win32::{
        Foundation::RECT,
        UI::{
            Controls::RichEdit::EM_GETCHARFORMAT,
            WindowsAndMessaging::{
                GetDlgItem, GetWindowRect, GetWindowTextW, PostMessageW, WM_CLOSE, WM_COMMAND,
            },
        },
    };

    fn selected(window: HWND, index: usize) -> CHARFORMATW {
        let selection = CHARRANGE {
            cpMin: i32::try_from(index).unwrap(),
            cpMax: i32::try_from(index + 1).unwrap(),
        };
        let mut format = CHARFORMATW {
            cbSize: u32::try_from(size_of::<CHARFORMATW>()).unwrap(),
            ..Default::default()
        };
        // SAFETY: this test owns both the control and the synchronous output buffer.
        unsafe {
            SendMessageW(
                window,
                EM_EXSETSEL,
                None,
                Some(LPARAM((&raw const selection) as isize)),
            );
            SendMessageW(
                window,
                EM_GETCHARFORMAT,
                Some(WPARAM(SCF_SELECTION as usize)),
                Some(LPARAM((&raw mut format) as isize)),
            );
        }
        format
    }

    #[test]
    #[ignore = "requires interactive Windows; verifies actual rich-edit formatting and stable layout"]
    fn inline_pairing_is_prominent_without_resizing() {
        let state = Arc::new(crate::ui::UiState::default());
        state.dark_mode.store(true, Ordering::Release);
        let window_state = Arc::clone(&state);
        let thread = std::thread::spawn(move || crate::ui::run(window_state));
        let deadline = Instant::now() + Duration::from_secs(10);
        let (window, control) = loop {
            let window = HWND(state.window_handle.load(Ordering::Acquire) as *mut _);
            if !window.is_invalid() {
                // SAFETY: only the newly created test window is queried.
                if let Ok(control) = unsafe {
                    GetDlgItem(
                        Some(window),
                        i32::try_from(crate::ui::DIAGNOSTIC_RESULT).unwrap(),
                    )
                } {
                    break (window, control);
                }
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        };
        std::thread::sleep(Duration::from_millis(600));
        let mut before = RECT::default();
        // SAFETY: the test window remains alive until WM_CLOSE below.
        unsafe {
            GetWindowRect(window, &raw mut before).unwrap();
        }
        andromon_net::PairingPresenter::present(
            &*state,
            &andromon_net::PairingPresentation {
                device_name: "Lenovo TB3-X70L".into(),
                client_id: "inline-pairing-test".into(),
                code: "123456".into(),
                ttl_seconds: 60,
                binding: 1,
            },
        );
        std::thread::sleep(Duration::from_millis(650));
        let mut buffer = [0_u16; 4096];
        // SAFETY: the buffer is correctly sized and contains no production PIN.
        let count = unsafe { GetWindowTextW(control, &mut buffer) };
        let text = String::from_utf16_lossy(&buffer[..usize::try_from(count).unwrap()]);
        assert!(text.contains("Lenovo TB3-X70L") && text.contains("123456"));
        let pin_offset = text.find("123456").unwrap();
        let index = text[..pin_offset]
            .replace("\r\n", "\r")
            .encode_utf16()
            .count();
        let format = selected(control, index);
        assert_ne!(format.dwEffects.0 & CFE_BOLD.0, 0);
        assert!(format.yHeight >= 300);
        assert_eq!(format.crTextColor, color(0x7d_d3_fc));
        let mut after = RECT::default();
        // SAFETY: native bounds are read without changing the window.
        unsafe {
            GetWindowRect(window, &raw mut after).unwrap();
        }
        assert_eq!(before, after, "pairing must not grow the host window");
        // Exercise the same header growth/shrink that happens as readiness and
        // connection details change on a running host, while retaining the PIN.
        state.status("Readiness changed\r\nDriver ready\r\nControl listening\r\nMedia listening\r\nDiscovery available\r\nTablet connected");
        std::thread::sleep(Duration::from_millis(650));
        let mut expanded = RECT::default();
        // SAFETY: this test still owns the live GUI window.
        unsafe { GetWindowRect(window, &raw mut expanded).unwrap() };
        assert!(expanded.bottom - expanded.top > before.bottom - before.top);
        state.status("");
        std::thread::sleep(Duration::from_millis(650));
        // SAFETY: this test still owns the live GUI window.
        unsafe { GetWindowRect(window, &raw mut after).unwrap() };
        assert_eq!(
            before, after,
            "header shrink must restore the compact layout"
        );
        if let Some(path) = std::env::var_os("ANDROMON_PAIRING_PREVIEW") {
            std::fs::write(path, format!("{}", window.0 as usize)).unwrap();
            std::thread::sleep(Duration::from_secs(8));
        }
        // SAFETY: only the theme of this test window is changed.
        unsafe {
            PostMessageW(
                Some(window),
                WM_COMMAND,
                WPARAM(crate::ui::TOGGLE_THEME),
                LPARAM(0),
            )
            .unwrap();
        }
        std::thread::sleep(Duration::from_millis(650));
        let format = selected(control, index);
        assert_ne!(format.dwEffects.0 & CFE_BOLD.0, 0);
        assert_eq!(format.crTextColor, color(0x07_57_a6));
        if let Some(path) = std::env::var_os("ANDROMON_PAIRING_PREVIEW") {
            let mut path = std::path::PathBuf::from(path);
            path.set_extension("light");
            std::fs::write(path, format!("{}", window.0 as usize)).unwrap();
            std::thread::sleep(Duration::from_secs(8));
        }
        // SAFETY: this closes only the test's own GUI thread.
        unsafe {
            PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        }
        thread.join().unwrap().unwrap();
        println!("INLINE_PAIRING_BOLD_ACCENT_BOTH_THEMES_STABLE_LAYOUT=passed");
    }
}
