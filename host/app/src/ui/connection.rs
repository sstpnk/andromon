#![allow(unsafe_code)]
use super::{CONNECTION, UiState, WINDOW, WindowContext, child, text};
use std::{io, sync::Arc};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::{
            Input::KeyboardAndMouse::EnableWindow,
            WindowsAndMessaging::{
                CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL, CBS_DROPDOWNLIST, SendMessageW,
                WINDOW_STYLE, WS_TABSTOP,
            },
        },
    },
    core::w,
};

pub(super) fn create(window: HWND) -> io::Result<HWND> {
    let control = child(
        window,
        w!("COMBOBOX"),
        "",
        WS_TABSTOP | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
        [152, 76, 96, 100],
        CONNECTION,
    )?;
    // SAFETY: the strings remain valid until the control has copied them.
    unsafe {
        for label in [w!("Wi-Fi"), w!("USB")] {
            SendMessageW(
                control,
                CB_ADDSTRING,
                None,
                Some(LPARAM(label.as_ptr() as isize)),
            );
        }
    }
    Ok(control)
}

pub(super) fn refresh(context: &WindowContext, running: bool) {
    // SAFETY: this control belongs to the calling GUI thread.
    unsafe {
        let selected = usize::from(
            context
                .state
                .usb_address
                .lock()
                .is_ok_and(|value| value.is_some()),
        );
        if SendMessageW(context.connection, CB_GETCURSEL, None, None).0 != selected.cast_signed() {
            SendMessageW(
                context.connection,
                CB_SETCURSEL,
                Some(WPARAM(selected)),
                None,
            );
        }
        let _ = EnableWindow(context.connection, !running);
    }
}

pub(super) fn heading(state: &UiState, status: &str) -> String {
    let usb = state.usb_address.lock().ok().and_then(|value| *value);
    let address = usb.map(|value| ("USB", value.into())).or_else(|| {
        state
            .wifi_address
            .lock()
            .ok()
            .and_then(|value| value.map(|ip| ("Wi-Fi", ip)))
    });
    address.map_or_else(
        || status.to_owned(),
        |(mode, ip)| format!("{mode}: {ip}. {status}"),
    )
}

pub(super) fn select() {
    let request = WINDOW.with(|context| {
        let context = context.borrow();
        let context = context.as_ref()?;
        // SAFETY: CB_GETCURSEL reads the selection from our own control.
        let selected = unsafe { SendMessageW(context.connection, CB_GETCURSEL, None, None).0 };
        let running = context
            .state
            .diagnostic
            .lock()
            .map_or(true, |value| value.running);
        refresh(context, running);
        if !matches!(selected, 0 | 1) {
            return None;
        }
        Some((Arc::clone(&context.state), selected == 1))
    });
    let Some((state, usb)) = request else { return };
    let Ok(mut diagnostic) = state.diagnostic.lock() else {
        return;
    };
    let configured = state.usb_address.lock().is_ok_and(|value| value.is_some());
    if diagnostic.running || usb == configured {
        return;
    }
    diagnostic.running = true;
    diagnostic.message = Some(
        if usb {
            text(
                "Переключение на USB… Подтвердите запрос Windows.",
                "Switching to USB… Confirm the Windows prompt.",
            )
        } else {
            text(
                "Переключение на Wi-Fi… Подтвердите запрос Windows.",
                "Switching to Wi-Fi… Confirm the Windows prompt.",
            )
        }
        .into(),
    );
    drop(diagnostic);
    WINDOW.with(|context| {
        if let Some(context) = context.borrow().as_ref() {
            refresh(context, true);
        }
    });
    std::thread::spawn(move || {
        let message = match crate::usb::configure(!usb) {
            Ok(report) => {
                if let Ok(mut address) = state.usb_address.lock() {
                    *address = report.address;
                }
                if usb {
                    report.message
                } else {
                    text(
                        "Выбран Wi-Fi. USB-настройка отменена. На планшете выберите Wi-Fi.",
                        "Wi-Fi selected. USB setup removed. Select Wi-Fi on the tablet.",
                    )
                    .into()
                }
            }
            Err(error) => format!(
                "{}\r\n{error}",
                text(
                    "Режим подключения не изменён.",
                    "Connection mode was not changed."
                )
            ),
        };
        if let Ok(mut diagnostic) = state.diagnostic.lock() {
            diagnostic.message = Some(message);
            diagnostic.running = false;
        }
    });
}
