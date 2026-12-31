#![allow(unsafe_code)]
use super::{CONNECTION, UiState, WINDOW, WindowContext, child, text};
use std::{io, sync::Arc};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        UI::{
            Input::KeyboardAndMouse::EnableWindow,
            WindowsAndMessaging::{
                CB_ADDSTRING, CB_GETCURSEL, CB_GETDROPPEDSTATE, CB_SETCURSEL, CBS_DROPDOWNLIST,
                CBS_HASSTRINGS, CBS_OWNERDRAWFIXED, SendMessageW, WINDOW_STYLE, WS_TABSTOP,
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
        WS_TABSTOP | WINDOW_STYLE((CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32),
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
    super::theme::subclass_combo(control)?;
    Ok(control)
}

pub(super) fn refresh(context: &WindowContext, running: bool) {
    let available = context.state.health.lock().is_ok_and(|health| {
        if context.state.usb_mode.load(super::Ordering::Acquire) {
            !health.usb.is_empty()
        } else {
            !health.lan.is_empty()
        }
    });
    super::theme::connection_available(available);
    // SAFETY: this control belongs to the calling GUI thread.
    unsafe {
        let selected = usize::from(context.state.usb_mode.load(super::Ordering::Acquire));
        // A timer must not overwrite an in-progress keyboard or mouse selection.
        if SendMessageW(context.connection, CB_GETDROPPEDSTATE, None, None).0 != 0 {
            return;
        }
        if SendMessageW(context.connection, CB_GETCURSEL, None, None).0 != selected.cast_signed() {
            SendMessageW(
                context.connection,
                CB_SETCURSEL,
                Some(WPARAM(selected)),
                None,
            );
        }
        let _ = EnableWindow(context.connection, !running);
        let _ = EnableWindow(context.setup, !running);
    }
}

#[cfg(test)]
pub(super) fn heading(state: &UiState, status: &str) -> String {
    let health = state.health.lock().unwrap();
    let usb = state.usb_mode.load(super::Ordering::Acquire);
    let address = if usb {
        health.usb.first()
    } else {
        health.lan.first()
    };
    address.map_or_else(
        || status.to_owned(),
        |ip| format!("{}: {ip}. {status}", if usb { "USB" } else { "Wi-Fi" }),
    )
}

pub(super) fn readiness(state: &UiState) -> String {
    let Ok(health) = state.health.lock() else {
        return text("Проверяю состояние…", "Checking status…").into();
    };
    let usb = state.usb_mode.load(super::Ordering::Acquire);
    let addresses = if usb { &health.usb } else { &health.lan };
    let address = addresses
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let network = if address.is_empty() {
        if usb {
            text("USB · сеть не найдена", "USB · network not found")
        } else {
            text(
                "Wi-Fi / LAN · сеть не найдена",
                "Wi-Fi / LAN · network not found",
            )
        }
        .to_owned()
    } else {
        format!("{} · {address}", if usb { "USB" } else { "Wi-Fi / LAN" })
    };
    let driver = if health.driver_available {
        if health.active_displays > 0 {
            text("активен", "active")
        } else {
            text("установлен, готов", "installed, ready")
        }
    } else if health.driver_installed {
        text("установлен, не отвечает", "installed, not responding")
    } else {
        text("не найден", "not found")
    };
    let (control, media, discovery) = state.ports.lock().map_or((44777, 44778, 44780), |v| *v);
    let listening = text("слушает", "listening");
    let stopped = text("не слушает", "not listening");
    let displays = if health.on_demand {
        format!(
            "{} {}",
            text(
                "экраны по требованию · активно",
                "on-demand displays · active"
            ),
            health.active_displays
        )
    } else {
        format!(
            "{} {}/{}",
            text("экранов активно", "displays active"),
            health.active_displays,
            health.available_displays
        )
    };
    format!(
        "{network}\r\n{} · {driver} · {displays}\r\nTCP {control} · {}   |   TCP {media} · {}\r\nUDP {discovery} · {}",
        text("Драйвер VDD", "VDD driver"),
        if state.control_ready.load(super::Ordering::Acquire) {
            listening
        } else {
            stopped
        },
        if state.media_ready.load(super::Ordering::Acquire) {
            listening
        } else {
            stopped
        },
        if state.discovery_ready.load(super::Ordering::Acquire) {
            text("поиск доступен", "discovery ready")
        } else {
            text("поиск недоступен", "discovery unavailable")
        }
    )
}

pub(super) fn instructions(state: &UiState) -> String {
    let usb = state.usb_mode.load(super::Ordering::Acquire);
    let health = state.health.lock().ok();
    if let Some(error) = health
        .as_ref()
        .and_then(|value| value.network_error.as_ref())
    {
        return format!(
            "{}: {error}",
            text("Не удалось проверить сеть", "Network check failed")
        );
    }
    let mut result = if usb {
        if health.as_ref().is_some_and(|value| value.usb.is_empty()) {
            text("На планшете: подключите кабель и включите USB-модем.\r\nAndroid 6 Lenovo: сначала USB → RNDIS, затем USB-модем.\r\nПосле переподключения кабеля режим может сброситься.",
                "On the tablet: connect USB and enable USB tethering.\r\nLenovo Android 6: USB → RNDIS, then USB tethering.\r\nReconnecting the cable may reset the USB mode.")
        } else {
            text("USB-сеть обнаружена. На планшете выберите USB и этот ПК.\r\nЕсли ПК не найден — значок сети справа, затем «Обновить» на планшете.\r\nИнтернет и отладка ADB для монитора не нужны.",
                "USB network found. Select USB and this PC on the tablet.\r\nIf not found: use the network icon on the right, then Refresh on the tablet.\r\nInternet access and ADB debugging are not required.")
        }
    } else {
        text("Планшет и ПК должны быть в одной локальной сети.\r\nНа планшете выберите Wi-Fi, затем этот ПК или его IP.\r\nЕсли ПК не найден — значок сети справа: настройка брандмауэра.",
            "Connect the tablet and PC to the same local network.\r\nSelect Wi-Fi on the tablet, then this PC or its IP address.\r\nIf the PC is not found, use the network icon on the right for firewall settings.")
    }.to_owned();
    if health.as_ref().is_some_and(|value| !value.driver_available) {
        result.push_str(text(
            "\r\nДрайвер недоступен: перезапустите хост для установки.",
            "\r\nDriver unavailable: restart the host to install it.",
        ));
    }
    result
}

pub(super) fn select() {
    let request = WINDOW.with(|context| {
        let context = context.borrow();
        let context = context.as_ref()?;
        let selected = unsafe { SendMessageW(context.connection, CB_GETCURSEL, None, None).0 };
        let running = context.state.diagnostic.lock().map_or(true, |v| v.running);
        if running {
            refresh(context, true);
            return None;
        }
        if !matches!(selected, 0 | 1) {
            return None;
        }
        Some((Arc::clone(&context.state), selected == 1))
    });
    let Some((state, usb)) = request else {
        return;
    };
    if let Err(error) = state.save_preference("usb_mode", usb) {
        state.logging_problem(&error);
        return;
    }
    state.usb_mode.store(usb, super::Ordering::Release);
    if let Ok(mut diagnostic) = state.diagnostic.lock()
        && diagnostic.mode.is_some()
    {
        diagnostic.message = None;
    }
    // Choosing Wi-Fi is immediate even when the previous USB adapter is absent.
    // Cleanup failure remains visible and can be retried, without locking selection.
    if !usb && crate::usb::configured_address().is_some() {
        configure(state, true, true);
    }
}

pub(super) fn setup() {
    let state = WINDOW.with(|slot| slot.borrow().as_ref().map(|value| Arc::clone(&value.state)));
    if let Some(state) = state {
        let usb = state.usb_mode.load(super::Ordering::Acquire);
        let description = if usb {
            text(
                "Подготовка USB-сети для Andromon. Сначала включите USB-модем на планшете.\r\n\r\nБудут настроены адрес адаптера и правила брандмауэра только для соединения с планшетом. Wi-Fi и VPN не изменяются.\r\n\r\nПродолжить? Windows запросит права администратора.",
                "Prepare the Andromon USB network. Enable USB tethering on the tablet first.\r\n\r\nThis configures the USB adapter and firewall rules for the tablet connection only. Wi-Fi and VPN remain unchanged.\r\n\r\nContinue? Windows will request administrator permission.",
            )
        } else {
            text(
                "Разрешить подключение планшета к Andromon по локальной сети.\r\n\r\nБудут добавлены правила брандмауэра для этого EXE: TCP 44777–44778 и поиск UDP 44780/5353, только на текущем LAN-адаптере и из его подсети. Профиль Windows и VPN не изменяются.\r\n\r\nПродолжить? Windows запросит права администратора.",
                "Allow tablets to connect to Andromon over the local network.\r\n\r\nAdds firewall rules for this EXE: TCP 44777–44778 and discovery UDP 44780/5353, restricted to the current LAN adapter and subnet. Windows network profiles and VPN remain unchanged.\r\n\r\nContinue? Windows will request administrator permission.",
            )
        };
        let wide: Vec<u16> = description.encode_utf16().chain(Some(0)).collect();
        // SAFETY: this modal explains the scoped network action before elevation.
        let answer = unsafe {
            windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                Some(super::HWND(
                    state.window_handle.load(super::Ordering::Acquire) as *mut _,
                )),
                windows::core::PCWSTR(wide.as_ptr()),
                windows::core::w!("Andromon · Network"),
                windows::Win32::UI::WindowsAndMessaging::MB_OKCANCEL
                    | windows::Win32::UI::WindowsAndMessaging::MB_ICONINFORMATION,
            )
        };
        if answer != windows::Win32::UI::WindowsAndMessaging::IDOK {
            return;
        }
        configure(state, false, false);
    }
}

fn configure(state: Arc<UiState>, remove: bool, cleanup: bool) {
    let usb = state.usb_mode.load(super::Ordering::Acquire);
    let Ok(mut diagnostic) = state.diagnostic.lock() else {
        return;
    };
    if diagnostic.running {
        return;
    }
    diagnostic.running = true;
    diagnostic.mode = Some(usb);
    diagnostic.message = Some(
        text(
            "Настройка сети… Подтвердите запрос Windows.",
            "Setting up the network… Confirm the Windows prompt.",
        )
        .into(),
    );
    drop(diagnostic);
    std::thread::spawn(move || {
        let result = if usb || cleanup {
            crate::usb::configure(remove)
        } else {
            crate::usb::configure_wifi()
        };
        let message = match result {
            Ok(report) => {
                if let Ok(mut address) = state.usb_address.lock() {
                    *address = report.address;
                }
                if cleanup {
                    text(
                        "Wi-Fi выбран. Предыдущая USB-настройка отменена.",
                        "Wi-Fi selected. Previous USB setup was removed.",
                    )
                    .to_owned()
                } else {
                    report.message
                }
            }
            Err(error) => format!(
                "{}\r\n{error}",
                if cleanup {
                    text(
                        "Wi-Fi выбран. USB-настройку пока не удалось отменить.",
                        "Wi-Fi selected. Previous USB setup could not be removed yet.",
                    )
                } else {
                    text(
                        "Не удалось настроить сеть.",
                        "Could not set up the network.",
                    )
                }
            ),
        };
        if let Ok(mut diagnostic) = state.diagnostic.lock() {
            diagnostic.message = Some(message);
            diagnostic.running = false;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::Ordering;
    use super::*;
    #[test]
    fn stale_usb_setup_never_claims_a_live_network() {
        let state = UiState::default();
        state.usb_mode.store(true, Ordering::Release);
        *state.usb_address.lock().unwrap() = Some("192.168.42.2".parse().unwrap());
        let result = readiness(&state);
        assert!(!result.contains("192.168.42.2"));
        assert!(instructions(&state).contains("RNDIS"));
        state
            .health
            .lock()
            .unwrap()
            .usb
            .push("192.168.42.3".parse().unwrap());
        assert!(readiness(&state).contains("192.168.42.3"));
        state.usb_mode.store(false, Ordering::Release);
        state
            .health
            .lock()
            .unwrap()
            .lan
            .push("192.168.1.13".parse().unwrap());
        assert!(readiness(&state).contains("192.168.1.13"));
        assert!(!readiness(&state).contains("192.168.42.3"));
    }
    #[test]
    fn listener_failures_are_reported_separately_from_installed_driver() {
        let state = UiState::default();
        *state.ports.lock().unwrap() = (44777, 44778, 44780);
        {
            let mut health = state.health.lock().unwrap();
            health.driver_installed = true;
            health.driver_available = true;
        }
        state.listeners_ready();
        state.discovery_status(true);
        let healthy = readiness(&state);
        state.media_stopped("test failure");
        assert_ne!(healthy, readiness(&state));
        state.stopped();
        assert!(!state.control_ready.load(Ordering::Acquire));
        assert!(!state.discovery_ready.load(Ordering::Acquire));
        assert_ne!(healthy, readiness(&state));
    }
}
