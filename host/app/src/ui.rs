//! Small native window for host status and local pairing codes.
#![allow(unsafe_code)]

use crate::{i18n::text, runtime::HostRuntime};
use andromon_net::{PairingPresentation, PairingPresenter};
use andromon_trust::{TrustStore, TrustedDevice};
use std::{
    cell::RefCell,
    io,
    net::{IpAddr, Ipv4Addr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicIsize, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Shell::{
                NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
                Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                CBN_SELCHANGE, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW,
                GetMessageW, HMENU, LB_ADDSTRING, LB_GETCURSEL, LB_RESETCONTENT, LB_SETCURSEL,
                LoadIconW, MSG, PostQuitMessage, RegisterClassW, SIZE_MINIMIZED, SW_HIDE,
                SW_RESTORE, SendMessageW, SetTimer, SetWindowTextW, ShowWindow, TranslateMessage,
                WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK,
                WM_SETFONT, WM_SIZE, WM_TIMER, WNDCLASSW, WS_BORDER, WS_CHILD, WS_CLIPCHILDREN,
                WS_OVERLAPPEDWINDOW, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
            },
        },
    },
    core::{PCWSTR, w},
};

mod connection;
mod icons;
mod information;
mod layout;
#[cfg(test)]
mod logging_tests;
mod theme;
mod tray;
mod updates;

static TASKBAR_CREATED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
#[cfg(test)]
static TEST_TRAY: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
pub struct UiState {
    logging_directory: Mutex<Option<std::path::PathBuf>>,
    status: Mutex<String>,
    diagnostic: Mutex<DiagnosticState>,
    pairing: Mutex<Option<PairingCode>>,
    management: Mutex<Option<DeviceManagement>>,
    window_handle: AtomicIsize,
    start_minimized: AtomicBool,
    wifi_address: Mutex<Option<IpAddr>>,
    usb_address: Mutex<Option<Ipv4Addr>>,
    usb_mode: AtomicBool,
    dark_mode: AtomicBool,
    health: Mutex<crate::health::Snapshot>,
    ports: Mutex<(u16, u16, u16)>,
    control_ready: AtomicBool,
    media_ready: AtomicBool,
    discovery_ready: AtomicBool,
}

#[derive(Default)]
struct DiagnosticState {
    running: bool,
    message: Option<String>,
    mode: Option<bool>,
}

impl DiagnosticState {
    fn visible(&self, usb: bool) -> &str {
        if self.mode.is_none_or(|mode| mode == usb) {
            self.message.as_deref().unwrap_or("")
        } else {
            ""
        }
    }
}

struct PairingCode {
    text: String,
    expires: Instant,
    binding: u64,
    client_id: String,
}

#[derive(Clone)]
struct DeviceManagement {
    trust: Arc<Mutex<TrustStore>>,
    runtime: Arc<HostRuntime>,
}

impl UiState {
    pub fn preferences(&self, config: &crate::config::HostConfig) {
        self.usb_mode.store(config.usb_mode, Ordering::Release);
        self.dark_mode.store(config.dark_mode, Ordering::Release);
        if let Ok(mut ports) = self.ports.lock() {
            *ports = (
                config.control_port,
                config.media_port,
                config.discovery_port,
            );
        }
    }
    fn save_preference(&self, name: &str, value: bool) -> Result<(), String> {
        let directory = self
            .logging_directory
            .lock()
            .map_err(|error| error.to_string())?;
        if let Some(directory) = directory.as_ref() {
            crate::config::HostConfig::save_flag(directory, name, value)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
    pub fn listeners_ready(&self) {
        self.control_ready.store(true, Ordering::Release);
        self.media_ready.store(true, Ordering::Release);
    }
    pub fn stopped(&self) {
        self.control_ready.store(false, Ordering::Release);
        self.media_ready.store(false, Ordering::Release);
        self.discovery_ready.store(false, Ordering::Release);
    }
    pub fn media_stopped(&self, error: &str) {
        self.media_ready.store(false, Ordering::Release);
        self.status(format!(
            "{}: {error}",
            text("Медиапорт остановлен", "Media listener stopped")
        ));
    }
    pub fn discovery_status(&self, ready: bool) {
        self.discovery_ready.store(ready, Ordering::Release);
    }
    pub async fn monitor(self: Arc<Self>) {
        loop {
            let snapshot = crate::health::snapshot().await;
            if let Ok(mut health) = self.health.lock() {
                *health = snapshot;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
    pub fn logging_preferences(&self, directory: std::path::PathBuf, problem: Option<String>) {
        if let Ok(mut current) = self.logging_directory.lock() {
            *current = Some(directory);
        }
        if let Some(problem) = problem {
            self.logging_problem(&problem);
        }
    }
    fn logging_problem(&self, problem: &str) {
        if let Ok(mut diagnostic) = self.diagnostic.lock() {
            diagnostic.mode = None;
            diagnostic.message = Some(format!(
                "{}\r\n{problem}",
                text(
                    "Не удалось настроить диагностический журнал",
                    "Could not configure diagnostic logging"
                )
            ));
        }
    }
    fn toggle_logging(&self) -> Result<(), String> {
        let preference = self
            .logging_directory
            .lock()
            .map_err(|error| error.to_string())?;
        let directory = preference.as_ref().ok_or("host is starting")?;
        let previous = andromon_log::enabled();
        let next = !previous;
        andromon_log::set_enabled(next).map_err(|error| error.to_string())?;
        let result = crate::config::HostConfig::save_logging(directory, next)
            .map_err(|error| error.to_string())
            .and_then(|()| crate::worker::sync_logging());
        if let Err(error) = result {
            andromon_log::set_enabled(previous)
                .map_err(|rollback| format!("{error}; {rollback}"))?;
            crate::config::HostConfig::save_logging(directory, previous)
                .map_err(|rollback| format!("{error}; {rollback}"))?;
            crate::worker::sync_logging().map_err(|rollback| format!("{error}; {rollback}"))?;
            return Err(error);
        }
        self.status(if next {
            text("Журналы включены", "Logging enabled")
        } else {
            text("Журналы выключены", "Logging disabled")
        });
        Ok(())
    }
    pub fn start_in_tray(&self) {
        self.start_minimized.store(true, Ordering::Release);
    }
    pub fn configure(&self, trust: Arc<Mutex<TrustStore>>, runtime: Arc<HostRuntime>) {
        if let Ok(mut address) = self.usb_address.lock() {
            *address = crate::usb::configured_address();
        }
        if let Ok(mut management) = self.management.lock() {
            *management = Some(DeviceManagement { trust, runtime });
        }
    }

    fn devices(&self) -> Result<Vec<TrustedDevice>, String> {
        let management = self
            .management
            .lock()
            .map_err(|error| error.to_string())?
            .clone();
        let Some(management) = management else {
            return Ok(Vec::new());
        };
        let devices = management
            .trust
            .lock()
            .map_err(|error| error.to_string())?
            .devices();
        Ok(devices)
    }

    fn revoke(&self, client_id: &str) -> Result<(), String> {
        let management = self
            .management
            .lock()
            .map_err(|error| error.to_string())?
            .clone()
            .ok_or("host is starting")?;
        management
            .trust
            .lock()
            .map_err(|error| error.to_string())?
            .revoke(client_id)
            .map_err(|error| error.to_string())?;
        management.runtime.disconnect(client_id)?;
        if let Ok(mut pairing) = self.pairing.lock()
            && pairing
                .as_ref()
                .is_some_and(|code| code.client_id == client_id)
        {
            *pairing = None;
        }
        Ok(())
    }
    pub fn status(&self, message: impl Into<String>) {
        if let Ok(mut status) = self.status.lock() {
            *status = message.into();
        }
    }

    pub fn wifi_address(&self, address: IpAddr) {
        if let Ok(mut current) = self.wifi_address.lock() {
            *current = Some(address);
        }
    }
}

impl PairingPresenter for UiState {
    fn present(&self, request: &PairingPresentation) {
        if let Ok(mut pairing) = self.pairing.lock() {
            *pairing = Some(PairingCode {
                text: format!(
                    "{}: {}\r\n{}: {}",
                    text("Устройство", "Device"),
                    request.device_name,
                    text("Код сопряжения", "Pairing code"),
                    request.code
                ),
                expires: Instant::now() + Duration::from_secs(request.ttl_seconds),
                binding: request.binding,
                client_id: request.client_id.clone(),
            });
        }
        let handle = self.window_handle.load(Ordering::Acquire);
        if handle != 0 {
            // SAFETY: this posts a notification without accessing the GUI from another thread.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(HWND(handle as *mut _)),
                    WM_APP + 2,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    fn clear(&self, binding: u64) {
        if let Ok(mut pairing) = self.pairing.lock()
            && pairing.as_ref().is_some_and(|code| code.binding == binding)
        {
            *pairing = None;
        }
    }
}

struct WindowContext {
    state: Arc<UiState>,
    status: HWND,
    tray: bool,
    devices: HWND,
    device_rows: Vec<TrustedDevice>,
    label: HWND,
    revoke: HWND,
    diagnose: HWND,
    connection: HWND,
    setup: HWND,
    information_label: HWND,
    theme_toggle: HWND,
    download: HWND,
    version: HWND,
    status_text: String,
    information_text: String,
    information_style_dark: Option<bool>,
    palette: theme::Palette,
    diagnostic: HWND,
    diagnostic_text: String,
    device_toggle: HWND,
    devices_open: bool,
    content_height: i32,
    font: windows::Win32::Graphics::Gdi::HFONT,
}
const DOWNLOAD_CLIENT: usize = 1009;
const CHECK_UPDATES: usize = 1010;
const SETUP_CONNECTION: usize = 1007;
const TOGGLE_THEME: usize = 1008;
const REVOKE_DEVICE: usize = 1002;
const DIAGNOSE: usize = 1003;
const CONNECTION: usize = 1006;
const DIAGNOSTIC_RESULT: usize = 1004;
const TOGGLE_DEVICES: usize = 1005;
thread_local! { static WINDOW: RefCell<Option<WindowContext>> = const { RefCell::new(None) }; }

fn set_text(handle: HWND, text: &str) {
    // Avoid invalidating/repainting every timer tick when nothing changed.
    let mut existing = vec![0_u16; text.encode_utf16().count() + 2];
    // SAFETY: the buffer is writable and the handle belongs to this GUI thread.
    let length =
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(handle, &mut existing) };
    if usize::try_from(length)
        .is_ok_and(|length| String::from_utf16_lossy(&existing[..length]) == text)
    {
        return;
    }
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    // SAFETY: the string is NUL-terminated and the control belongs to this thread.
    unsafe {
        let _ = SetWindowTextW(handle, PCWSTR(wide.as_ptr()));
    }
}

fn selected_device(context: &WindowContext) -> Option<String> {
    // SAFETY: devices is the list box owned by this GUI thread.
    let index = unsafe {
        SendMessageW(
            context.devices,
            LB_GETCURSEL,
            Some(WPARAM(0)),
            Some(LPARAM(0)),
        )
    }
    .0;
    usize::try_from(index)
        .ok()
        .and_then(|index| context.device_rows.get(index))
        .map(|device| device.client_id.clone())
}

fn update_devices(context: &mut WindowContext) {
    let rows = match context.state.devices() {
        Ok(rows) => rows,
        Err(error) => {
            context.state.status(format!(
                "{}: {error}",
                text("Ошибка списка устройств", "Device list error")
            ));
            return;
        }
    };
    if rows == context.device_rows {
        return;
    }
    let selected = selected_device(context);
    // SAFETY: this is a synchronous message to the list box owned by this thread.
    unsafe {
        SendMessageW(
            context.devices,
            LB_RESETCONTENT,
            Some(WPARAM(0)),
            Some(LPARAM(0)),
        );
    }
    for (index, device) in rows.iter().enumerate() {
        let text: Vec<u16> = device.name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: LB_ADDSTRING copies the terminated text before returning.
        unsafe {
            SendMessageW(
                context.devices,
                LB_ADDSTRING,
                Some(WPARAM(0)),
                Some(LPARAM(text.as_ptr() as isize)),
            );
            if selected.as_ref() == Some(&device.client_id) {
                SendMessageW(
                    context.devices,
                    LB_SETCURSEL,
                    Some(WPARAM(index)),
                    Some(LPARAM(0)),
                );
            }
        }
    }
    context.device_rows = rows;
}

fn revoke_selected_device() {
    let request = WINDOW.with(|context| {
        let context = context.borrow();
        let context = context.as_ref()?;
        Some((Arc::clone(&context.state), selected_device(context)?))
    });
    if let Some((state, client_id)) = request {
        state.status(text(
            "Отзываю доступ устройства…",
            "Revoking device access…",
        ));
        std::thread::spawn(move || match state.revoke(&client_id) {
            Ok(()) => state.status(text(
                "Доступ отозван. Для подключения потребуется новый код.",
                "Access revoked. A new pairing code is required to reconnect.",
            )),
            Err(error) => state.status(format!(
                "{}: {error}",
                text("Не удалось отозвать доступ", "Could not revoke access")
            )),
        });
    }
}

fn diagnose_host() {
    let request = WINDOW.with(|context| {
        let context = context.borrow();
        let state = Arc::clone(&context.as_ref()?.state);
        let runtime = state.management.lock().ok()?.as_ref()?.runtime.clone();
        Some((state, runtime))
    });
    if let Some((state, runtime)) = request {
        {
            let Ok(mut diagnostic) = state.diagnostic.lock() else {
                return;
            };
            if diagnostic.running {
                return;
            }
            diagnostic.running = true;
            diagnostic.mode = None;
            diagnostic.message = Some(text(
                "Проверка выполняется…\r\nВиртуальный экран появится и исчезнет. Дождитесь результата здесь.",
                "Test in progress…\r\nA virtual display will appear and disappear. Wait for the result here.",
            ).to_owned());
        }
        std::thread::spawn(move || {
            let message = match runtime.self_test() {
                Ok(mode) => format!(
                    "{}\r\n{}×{}: {}\r\n{}",
                    text("Проверка пройдена", "Test passed"),
                    mode.w,
                    mode.h,
                    text(
                        "виртуальный экран, захват и H.264 работают.",
                        "virtual display, capture and H.264 work."
                    ),
                    text(
                        "Исходные экраны восстановлены. Для изображения на планшете нужен Android-клиент.",
                        "Original displays restored. An Android client is needed to view the image on a tablet."
                    )
                ),
                Err(error) => format!("{}\r\n{error}", text("Проверка не пройдена", "Test failed")),
            };
            if let Ok(mut diagnostic) = state.diagnostic.lock() {
                diagnostic.message = Some(message);
                diagnostic.running = false;
            }
        });
    }
}

#[allow(clippy::too_many_lines)]
fn refresh(context: &mut WindowContext) {
    if let Ok(diagnostic) = context.state.diagnostic.lock() {
        let message = diagnostic.visible(context.state.usb_mode.load(Ordering::Acquire));
        if context.diagnostic_text != message {
            context.diagnostic_text = message.to_owned();
        }
        // SAFETY: this button belongs to the current GUI thread.
        unsafe {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                context.diagnose,
                !diagnostic.running,
            );
        }
        connection::refresh(context, diagnostic.running);
    }
    let sessions = context
        .state
        .management
        .lock()
        .ok()
        .and_then(|management| {
            management
                .as_ref()
                .map(|value| value.runtime.session_status())
        })
        .unwrap_or_default();
    let details = if sessions.is_empty() {
        text(
            "Планшет не подключён · ожидаю подключения",
            "No tablet connected · waiting for a connection",
        )
        .to_owned()
    } else {
        sessions
            .into_iter()
            .map(|(id, mode, encoder)| {
                let name = context
                    .device_rows
                    .iter()
                    .find(|row| row.client_id == id)
                    .map_or(id.as_str(), |row| row.name.as_str());
                format!(
                    "{name} · {}×{} · {}",
                    mode.w,
                    mode.h,
                    encoder.map_or(
                        text("Ожидание видео", "Waiting for video"),
                        |encoder| if encoder.contains("software") {
                            "H.264 CPU"
                        } else {
                            "H.264 GPU"
                        }
                    )
                )
            })
            .collect::<Vec<_>>()
            .join("\r\n")
    };
    let readiness = connection::readiness(&context.state);
    context.status_text = format!("{readiness}\r\n{details}");
    if let Ok(event) = context.state.status.lock()
        && !event.is_empty()
    {
        context.status_text.push_str("\r\n");
        context.status_text.push_str(&event);
    }
    let mut information_text = connection::instructions(&context.state);
    if !context.diagnostic_text.is_empty() {
        information_text.push_str("\r\n\r\n");
        information_text.push_str(&context.diagnostic_text);
    }
    set_text(context.status, &context.status_text);
    let pairing = context.state.pairing.lock().ok().and_then(|mut pairing| {
        if pairing
            .as_ref()
            .is_some_and(|code| Instant::now() >= code.expires)
        {
            *pairing = None;
        }
        pairing.as_ref().map(|code| code.text.clone())
    });
    information::update(context, pairing.as_deref(), &information_text);
    set_text(
        context.theme_toggle,
        if context.palette.dark {
            text("Светлая тема", "Light theme")
        } else {
            text("Тёмная тема", "Dark theme")
        },
    );
    set_text(
        context.setup,
        if context.state.usb_mode.load(Ordering::Acquire) {
            text("Настройки USB", "USB settings")
        } else {
            text("Настройки Wi-Fi", "Wi-Fi settings")
        },
    );
    update_devices(context);
    set_text(
        context.device_toggle,
        &format!(
            "{} ({})",
            text("Устройства", "Devices"),
            context.device_rows.len()
        ),
    );
    // SAFETY: this is a button owned by the UI thread.
    unsafe {
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
            context.revoke,
            selected_device(context).is_some(),
        );
    }
    let handle = HWND(context.state.window_handle.load(Ordering::Acquire) as *mut _);
    layout::resize(handle, context);
}

fn handle_button(window: HWND, id: usize) -> bool {
    match id {
        TOGGLE_DEVICES => toggle_devices(window),
        DIAGNOSE => diagnose_host(),
        SETUP_CONNECTION => connection::setup(),
        TOGGLE_THEME => toggle_theme(window),
        DOWNLOAD_CLIENT => download_client(window),
        CHECK_UPDATES => updates::check(window),
        REVOKE_DEVICE => revoke_selected_device(),
        _ => return false,
    }
    true
}

fn download_client(window: HWND) {
    let url = windows::core::w!("https://github.com/sstpnk/andromon/releases/latest");
    // SAFETY: this opens a fixed HTTPS download page in the user's default browser.
    let result = unsafe {
        windows::Win32::UI::Shell::ShellExecuteW(
            Some(window),
            w!("open"),
            url,
            None,
            None,
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        WINDOW.with(|slot| {
            if let Some(context) = slot.borrow().as_ref() {
                context.state.status(text(
                    "Откройте github.com/sstpnk/andromon/releases/latest для загрузки APK.",
                    "Open github.com/sstpnk/andromon/releases/latest to download the APK.",
                ));
            }
        });
    }
}

fn toggle_theme(window: HWND) {
    WINDOW.with(|slot| {
        if let Some(context) = slot.borrow_mut().as_mut() {
            let dark = !context.palette.dark;
            if let Err(error) = context.state.save_preference("dark_mode", dark) {
                context.state.logging_problem(&error);
                return;
            }
            context.state.dark_mode.store(dark, Ordering::Release);
            context.palette = theme::Palette::new(dark);
            theme::apply(window, context);
        }
    });
}

fn toggle_logging() {
    if let Some(state) = WINDOW.with(|context| {
        context
            .borrow()
            .as_ref()
            .map(|context| Arc::clone(&context.state))
    }) {
        std::thread::spawn(move || {
            if let Err(error) = state.toggle_logging() {
                state.logging_problem(&error);
            }
        });
    }
}

#[allow(clippy::too_many_lines)]
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        windows::Win32::UI::WindowsAndMessaging::WM_CTLCOLORSTATIC
        | windows::Win32::UI::WindowsAndMessaging::WM_CTLCOLOREDIT
        | windows::Win32::UI::WindowsAndMessaging::WM_CTLCOLORLISTBOX
        | windows::Win32::UI::WindowsAndMessaging::WM_CTLCOLORBTN => {
            theme::control_color(message, wparam, lparam)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_ERASEBKGND => theme::erase(hwnd, wparam),
        windows::Win32::UI::WindowsAndMessaging::WM_DRAWITEM => theme::draw_button(lparam),
        windows::Win32::UI::WindowsAndMessaging::WM_MEASUREITEM => {
            theme::measure_combo(hwnd, lparam)
        }
        WM_COMMAND
            if wparam.0 & 0xffff == CONNECTION && wparam.0 >> 16 == CBN_SELCHANGE as usize =>
        {
            connection::select();
            LRESULT(0)
        }
        WM_COMMAND if wparam.0 >> 16 == 0 && handle_button(hwnd, wparam.0 & 0xffff) => LRESULT(0),
        value if value != 0 && value == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            let added = add_tray_icon(hwnd).unwrap_or(false);
            WINDOW.with(|context| {
                if let Some(context) = context.borrow_mut().as_mut() {
                    context.tray = added;
                }
            });
            if !added {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
            }
            LRESULT(0)
        }
        value
            if value == WM_APP + 1
                && matches!(
                    u32::try_from(lparam.0).ok(),
                    Some(
                        windows::Win32::UI::WindowsAndMessaging::WM_RBUTTONUP
                            | windows::Win32::UI::WindowsAndMessaging::WM_CONTEXTMENU
                    )
                ) =>
        {
            if let Err(error) = tray::menu(hwnd) {
                andromon_log::event!("andromon tray menu: {error}");
            }
            LRESULT(0)
        }
        value if value == WM_APP + 4 => {
            toggle_logging();
            LRESULT(0)
        }
        value if value == WM_APP + 5 => {
            updates::show(hwnd);
            LRESULT(0)
        }
        #[cfg(test)]
        value if value == WM_APP + 3 => LRESULT(isize::from(WINDOW.with(|context| {
            context
                .borrow()
                .as_ref()
                .is_some_and(|context| context.tray)
        }))),
        value if value == WM_APP + 2 => {
            if std::env::var_os("ANDROMON_TEST_HIDDEN").is_none() {
                // SAFETY: a pairing code is presented in this process's own window.
                unsafe {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
            }
            LRESULT(0)
        }
        WM_SIZE if wparam.0 == SIZE_MINIMIZED as usize => {
            hide_on_minimize(hwnd);
            LRESULT(0)
        }
        WM_SIZE => {
            WINDOW.with(|context| {
                if let Ok(mut context) = context.try_borrow_mut()
                    && let Some(context) = context.as_mut()
                {
                    layout::resize(hwnd, context);
                }
            });
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_DPICHANGED => {
            // SAFETY: WM_DPICHANGED supplies a valid suggested rectangle.
            unsafe {
                layout::dpi_changed(hwnd, lparam);
            }
            LRESULT(0)
        }
        value
            if value == WM_APP + 1
                && usize::try_from(lparam.0).ok() == Some(WM_LBUTTONDBLCLK as usize) =>
        {
            // SAFETY: Explorer reports the event for this window's tray icon.
            unsafe {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            WINDOW.with(|context| {
                if let Some(context) = context.borrow_mut().as_mut() {
                    refresh(context);
                }
            });
            LRESULT(0)
        }
        WM_DESTROY => {
            destroy_window(hwnd);
            LRESULT(0)
        }
        // SAFETY: unhandled messages are forwarded with their original parameters.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn toggle_devices(window: HWND) {
    WINDOW.with(|slot| {
        if let Some(context) = slot.borrow_mut().as_mut() {
            context.devices_open = !context.devices_open;
            layout::resize(window, context);
        }
    });
}

fn hide_on_minimize(hwnd: HWND) {
    WINDOW.with(|context| {
        if context
            .borrow()
            .as_ref()
            .is_some_and(|context| context.tray)
        {
            // SAFETY: this window is owned by the current GUI thread.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    });
}

fn destroy_window(hwnd: HWND) {
    WINDOW.with(|context| {
        if let Some(context) = context.borrow().as_ref() {
            context.state.window_handle.store(0, Ordering::Release);
            // SAFETY: the font was created exclusively for this window's controls.
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::DeleteObject(context.font.into());
            }
        }
        if context
            .borrow()
            .as_ref()
            .is_some_and(|context| context.tray)
        {
            let data = NOTIFYICONDATAW {
                cbSize: u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>()).unwrap_or_default(),
                hWnd: hwnd,
                uID: 1,
                ..Default::default()
            };
            // SAFETY: this identifies the tray icon owned by the window.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &raw const data);
            }
        }
    });
    // SAFETY: this is called on the window's message-loop thread.
    unsafe {
        PostQuitMessage(0);
    }
}

fn add_tray_icon(window: HWND) -> io::Result<bool> {
    if std::env::var_os("ANDROMON_TEST_HIDDEN").is_some() {
        #[cfg(not(test))]
        return Ok(false);
        #[cfg(test)]
        if !TEST_TRAY.load(Ordering::Relaxed) {
            return Ok(false);
        }
    }
    let icon = app_icon()?;
    let mut data = NOTIFYICONDATAW {
        cbSize: u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>()).map_err(io::Error::other)?,
        hWnd: window,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_APP + 1,
        hIcon: icon,
        ..Default::default()
    };
    for (destination, source) in data.szTip.iter_mut().zip("Andromon Host".encode_utf16()) {
        *destination = source;
    }
    // SAFETY: the tray descriptor refers to this window and a system-owned icon.
    Ok(unsafe { Shell_NotifyIconW(NIM_ADD, &raw const data).as_bool() })
}

fn child(
    window: HWND,
    class: PCWSTR,
    title: &str,
    style: WINDOW_STYLE,
    rect: [i32; 4],
    id: usize,
) -> io::Result<HWND> {
    let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
    // SAFETY: class/title are terminated and the parent belongs to this GUI thread.
    let style = if class == w!("BUTTON") {
        style | WINDOW_STYLE(windows::Win32::UI::WindowsAndMessaging::BS_OWNERDRAW as u32)
    } else {
        style
    };
    let handle = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            PCWSTR(title.as_ptr()),
            WS_CHILD | WS_VISIBLE | style,
            rect[0],
            rect[1],
            rect[2],
            rect[3],
            Some(window),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
    }
    .map_err(io::Error::other)?;
    // SAFETY: DEFAULT_GUI_FONT is system-owned; WM_SETFONT only stores the shared font handle.
    unsafe {
        let font = windows::Win32::Graphics::Gdi::GetStockObject(
            windows::Win32::Graphics::Gdi::DEFAULT_GUI_FONT,
        );
        SendMessageW(
            handle,
            WM_SETFONT,
            Some(WPARAM(font.0 as usize)),
            Some(LPARAM(1)),
        );
    }
    Ok(handle)
}

fn message_loop() -> io::Result<()> {
    let mut message = MSG::default();
    loop {
        // SAFETY: message is a valid output pointer on the owning thread.
        let result = unsafe { GetMessageW(&raw mut message, None, 0, 0) }.0;
        if result == -1 {
            return Err(io::Error::last_os_error());
        }
        if result == 0 {
            break;
        }
        // SAFETY: GetMessageW initialized this MSG.
        unsafe {
            let _ = TranslateMessage(&raw const message);
            DispatchMessageW(&raw const message);
        }
    }
    Ok(())
}

fn register_window_class() -> io::Result<HINSTANCE> {
    // SAFETY: the null module name requests the current executable's module handle.
    let module = unsafe { GetModuleHandleW(None) }.map_err(io::Error::other)?;
    let instance = HINSTANCE(module.0);
    let class = WNDCLASSW {
        hInstance: instance,
        lpszClassName: w!("AndromonHostWindow"),
        lpfnWndProc: Some(window_proc),
        hIcon: app_icon()?,
        hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH::default(),
        ..Default::default()
    };
    // SAFETY: the class describes a valid callback and static class name.
    if unsafe { RegisterClassW(&raw const class) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(instance)
}

pub fn run(state: Arc<UiState>) -> io::Result<()> {
    // SAFETY: this only obtains Explorer's registered restart notification ID.
    TASKBAR_CREATED.store(
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(w!("TaskbarCreated"))
        },
        Ordering::Relaxed,
    );
    let instance = register_window_class()?;
    // SAFETY: class and title strings are static, and the window is owned by this thread.
    let visibility = if std::env::var_os("ANDROMON_TEST_HIDDEN").is_some()
        || state.start_minimized.load(Ordering::Acquire)
    {
        WINDOW_STYLE(0)
    } else {
        WS_VISIBLE
    };
    let window = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("AndromonHostWindow"),
            w!("Andromon Host"),
            (WS_OVERLAPPEDWINDOW
                & !windows::Win32::UI::WindowsAndMessaging::WS_MAXIMIZEBOX
                & !windows::Win32::UI::WindowsAndMessaging::WS_THICKFRAME)
                | WS_CLIPCHILDREN
                | visibility,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            600,
            430,
            None,
            None,
            Some(instance),
            None,
        )
    }
    .map_err(io::Error::other)?;
    state
        .window_handle
        .store(window.0 as isize, Ordering::Release);
    let context = create_context(window, state)?;
    theme::apply(window, &context);
    WINDOW.with(|slot| *slot.borrow_mut() = Some(context));
    WINDOW.with(|context| {
        if let Some(context) = context.borrow_mut().as_mut() {
            layout::resize(window, context);
        }
    });
    // SAFETY: the timer belongs to the window and is destroyed with it.
    if unsafe { SetTimer(Some(window), 1, 250, None) } == 0 {
        return Err(io::Error::last_os_error());
    }
    andromon_log::event!("andromon host window ready");
    let result = message_loop();
    WINDOW.with(|context| *context.borrow_mut() = None);
    result
}

#[allow(clippy::too_many_lines)]
fn create_context(window: HWND, state: Arc<UiState>) -> io::Result<WindowContext> {
    let status = child(
        window,
        w!("STATIC"),
        text("Запуск…", "Starting…"),
        WINDOW_STYLE(0),
        [20, 20, 540, 40],
        0,
    )?;
    let information_label = child(
        window,
        w!("STATIC"),
        text("Подключение и проверка", "Connection and diagnostics"),
        WINDOW_STYLE(0),
        [20, 140, 480, 20],
        0,
    )?;
    let diagnostic = information::create(window)?;
    let label = child(
        window,
        w!("STATIC"),
        text("Доверенные устройства", "Trusted devices"),
        WINDOW_STYLE(0),
        [20, 140, 480, 22],
        0,
    )?;
    let devices = child(
        window,
        w!("LISTBOX"),
        "",
        WS_BORDER | WS_VSCROLL | WS_TABSTOP,
        [20, 170, 540, 130],
        1001,
    )?;
    let revoke = child(
        window,
        w!("BUTTON"),
        text("Отозвать доступ", "Revoke access"),
        WS_TABSTOP,
        [20, 315, 360, 32],
        REVOKE_DEVICE,
    )?;
    let tray = add_tray_icon(window)?;
    let diagnose = child(
        window,
        w!("BUTTON"),
        text("Тест экрана и кодирования", "Test display and encoder"),
        WS_TABSTOP,
        [390, 315, 170, 32],
        DIAGNOSE,
    )?;
    let device_toggle = child(
        window,
        w!("BUTTON"),
        text("Устройства", "Devices"),
        WS_TABSTOP,
        [16, 76, 195, 32],
        TOGGLE_DEVICES,
    )?;
    let connection = connection::create(window)?;
    let setup = child(
        window,
        w!("BUTTON"),
        "",
        WS_TABSTOP,
        [152, 100, 160, 30],
        SETUP_CONNECTION,
    )?;
    let theme_toggle = child(
        window,
        w!("BUTTON"),
        "",
        WS_TABSTOP,
        [324, 100, 176, 30],
        TOGGLE_THEME,
    )?;
    let download = child(
        window,
        w!("BUTTON"),
        text("Скачать Android-клиент", "Download Android client"),
        WS_TABSTOP,
        [284, 20, 216, 28],
        DOWNLOAD_CLIENT,
    )?;
    let version = child(
        window,
        w!("BUTTON"),
        &updates::label(),
        WS_TABSTOP,
        [364, 54, 120, 30],
        CHECK_UPDATES,
    )?;
    icons::tooltips(window, download, theme_toggle, diagnose, setup, version)?;
    let palette = theme::Palette::new(state.dark_mode.load(Ordering::Acquire));
    if !tray
        && state.start_minimized.load(Ordering::Acquire)
        && std::env::var_os("ANDROMON_TEST_HIDDEN").is_none()
    {
        // SAFETY: if Explorer rejected the tray icon, keep the application reachable through its window.
        unsafe {
            let _ = ShowWindow(window, SW_RESTORE);
        }
    }
    Ok(WindowContext {
        state,
        status,
        tray,
        devices,
        device_rows: Vec::new(),
        label,
        revoke,
        diagnose,
        connection,
        setup,
        information_label,
        theme_toggle,
        download,
        version,
        palette,
        status_text: String::new(),
        information_text: String::new(),
        information_style_dark: None,
        diagnostic,
        diagnostic_text: String::new(),
        device_toggle,
        devices_open: false,
        content_height: 0,
        font: windows::Win32::Graphics::Gdi::HFONT::default(),
    })
}

fn app_icon() -> io::Result<windows::Win32::UI::WindowsAndMessaging::HICON> {
    // SAFETY: resource 101 is embedded by build.rs in this executable (including native tests).
    unsafe {
        let module = GetModuleHandleW(None).map_err(io::Error::other)?;
        LoadIconW(Some(HINSTANCE(module.0)), PCWSTR(101_usize as *const u16))
            .map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{GetDlgItem, PostMessageW, WM_CLOSE};

    #[test]
    fn changing_network_mode_hides_only_the_previous_network_result() {
        let mut diagnostic = DiagnosticState {
            message: Some("USB setup failed".into()),
            mode: Some(true),
            ..DiagnosticState::default()
        };
        assert_eq!(diagnostic.visible(true), "USB setup failed");
        assert_eq!(diagnostic.visible(false), "");
        diagnostic.message = Some("H.264 self-test passed".into());
        diagnostic.mode = None;
        assert_eq!(diagnostic.visible(false), "H.264 self-test passed");
        assert_eq!(diagnostic.visible(true), "H.264 self-test passed");
    }

    #[test]
    #[ignore = "temporarily activates VDD through the real Test host button"]
    fn self_test_button_restores_the_original_displays() {
        let before = andromon_display::enumerate_monitors().unwrap();
        let dir = std::env::temp_dir().join(format!("andromon-ui-selftest-{}", std::process::id()));
        let state = Arc::new(UiState::default());
        state.status("Host address remains visible");
        state.configure(
            Arc::new(Mutex::new(TrustStore::load_or_create(&dir).unwrap())),
            Arc::new(HostRuntime::new(44778).unwrap()),
        );
        let window_state = Arc::clone(&state);
        let window = std::thread::spawn(move || run(window_state));
        let deadline = Instant::now() + Duration::from_secs(20);
        let handle = loop {
            let handle = state.window_handle.load(Ordering::Acquire);
            if handle != 0 {
                break HWND(handle as *mut _);
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        };
        // SAFETY: this test owns the hidden host window and presses its own diagnostic button.
        unsafe {
            PostMessageW(Some(handle), WM_COMMAND, WPARAM(DIAGNOSE), LPARAM(0)).unwrap();
        }
        loop {
            let diagnostic = state.diagnostic.lock().unwrap();
            if !diagnostic.running
                && diagnostic
                    .message
                    .as_deref()
                    .is_some_and(|message| message.contains("H.264"))
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "host self-test failed: {:?}",
                diagnostic.message
            );
            drop(diagnostic);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(before, andromon_display::enumerate_monitors().unwrap());
        assert_eq!(
            *state.status.lock().unwrap(),
            "Host address remains visible"
        );
        state.status("Another host status update");
        std::thread::sleep(Duration::from_millis(600));
        // SAFETY: read the actual result control after two UI refresh intervals.
        unsafe {
            let result =
                GetDlgItem(Some(handle), i32::try_from(DIAGNOSTIC_RESULT).unwrap()).unwrap();
            let mut buffer = [0_u16; 2048];
            let length =
                windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(result, &mut buffer);
            let visible = String::from_utf16_lossy(&buffer[..usize::try_from(length).unwrap()]);
            assert!(
                visible.contains("H.264"),
                "persistent result missing: {visible}"
            );
            assert!(
                visible.contains(&connection::instructions(&state)),
                "connection preparation and diagnostic result must share one control: {visible}"
            );
        }
        // SAFETY: the window remains owned by this test until WM_CLOSE.
        unsafe {
            PostMessageW(Some(handle), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        }
        window.join().unwrap().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        println!("HOST_SELF_TEST_BUTTON=passed");
    }

    #[test]
    #[ignore = "temporarily creates a tray icon and verifies restore/minimize on the interactive desktop"]
    fn tray_restores_and_hides_the_window() {
        use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
        TEST_TRAY.store(true, Ordering::Relaxed);
        let state = Arc::new(UiState::default());
        state.start_in_tray();
        let window_state = Arc::clone(&state);
        let window = std::thread::spawn(move || run(window_state));
        let deadline = Instant::now() + Duration::from_secs(5);
        let handle = loop {
            let handle = state.window_handle.load(Ordering::Acquire);
            if handle != 0 {
                break HWND(handle as *mut _);
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        };
        // SAFETY: the window and its tray icon are owned by this test.
        unsafe {
            while SendMessageW(handle, WM_APP + 3, Some(WPARAM(0)), Some(LPARAM(0))).0 == 0 {
                assert!(Instant::now() < deadline, "Explorer rejected the tray icon");
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(!IsWindowVisible(handle).as_bool());
            SendMessageW(
                handle,
                WM_APP + 1,
                Some(WPARAM(1)),
                Some(LPARAM(isize::try_from(WM_LBUTTONDBLCLK).unwrap())),
            );
            assert!(IsWindowVisible(handle).as_bool());
            SendMessageW(
                handle,
                WM_SIZE,
                Some(WPARAM(SIZE_MINIMIZED as usize)),
                Some(LPARAM(0)),
            );
            assert!(!IsWindowVisible(handle).as_bool());
            PostMessageW(Some(handle), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        }
        window.join().unwrap().unwrap();
        TEST_TRAY.store(false, Ordering::Relaxed);
    }

    #[test]
    fn clearing_an_old_pairing_does_not_hide_a_new_code() {
        let state = UiState::default();
        state.present(&PairingPresentation {
            device_name: "tablet".into(),
            client_id: "1234567890abcdef".into(),
            code: "123456".into(),
            ttl_seconds: 30,
            binding: 2,
        });
        state.clear(1);
        assert!(state.pairing.lock().unwrap().is_some());
        state.clear(2);
        assert!(state.pairing.lock().unwrap().is_none());
    }

    #[test]
    #[ignore = "requires an interactive desktop; run with ANDROMON_TEST_HIDDEN=1"]
    fn revokes_the_device_selected_in_the_window() {
        assert!(std::env::var_os("ANDROMON_TEST_HIDDEN").is_some());
        let dir = std::env::temp_dir().join(format!(
            "andromon-ui-revoke-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let now = std::time::SystemTime::now();
        let mut trust = TrustStore::load_or_create(&dir).unwrap();
        let challenge = trust
            .start_pairing("a1b2c3d4e5f60718".into(), "test tablet".into(), now)
            .unwrap();
        let grant = trust
            .confirm_pairing(&challenge.code, challenge.binding, now)
            .unwrap();
        let trust = Arc::new(Mutex::new(trust));
        let state = Arc::new(UiState::default());
        state.configure(
            Arc::clone(&trust),
            Arc::new(HostRuntime::new(44778).unwrap()),
        );
        let window_state = Arc::clone(&state);
        let window = std::thread::spawn(move || run(window_state));
        let deadline = Instant::now() + Duration::from_secs(5);
        let handle = loop {
            let handle = state.window_handle.load(Ordering::Acquire);
            if handle != 0 {
                break HWND(handle as *mut _);
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(20));
        };
        // SAFETY: this test owns the hidden window and waits for its listbox to populate.
        unsafe {
            let list = loop {
                if let Ok(list) = GetDlgItem(Some(handle), 1001) {
                    break list;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(20));
            };
            while SendMessageW(list, LB_SETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0 == -1 {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(20));
            }
            PostMessageW(Some(handle), WM_COMMAND, WPARAM(REVOKE_DEVICE), LPARAM(0)).unwrap();
        }
        while trust.lock().unwrap().is_paired(&grant.client_id) {
            assert!(
                Instant::now() < deadline,
                "GUI did not revoke the selected device"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        // SAFETY: the hidden window remains owned by this test until WM_CLOSE.
        unsafe { PostMessageW(Some(handle), WM_CLOSE, WPARAM(0), LPARAM(0)) }.unwrap();
        window.join().unwrap().unwrap();
        let mut reloaded = TrustStore::load_or_create(&dir).unwrap();
        assert_eq!(
            reloaded.authenticate(&grant.client_id, &grant.token, now),
            andromon_trust::AuthResult::Denied
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop; run with ANDROMON_TEST_HIDDEN=1"]
    fn creates_and_closes_the_window() {
        assert!(std::env::var_os("ANDROMON_TEST_HIDDEN").is_some());
        let state = Arc::new(UiState::default());
        let worker_state = Arc::clone(&state);
        let worker = std::thread::spawn(move || run(worker_state));
        let deadline = Instant::now() + Duration::from_secs(5);
        let handle = loop {
            let handle = state.window_handle.load(Ordering::Acquire);
            if handle != 0 {
                break handle;
            }
            assert!(Instant::now() < deadline, "window was not created");
            std::thread::sleep(Duration::from_millis(20));
        };
        // SAFETY: the handle was just published by the GUI thread and remains alive until WM_CLOSE.
        unsafe {
            let window = HWND(handle as *mut _);
            let toggle = loop {
                if let Ok(button) = GetDlgItem(Some(window), i32::try_from(TOGGLE_DEVICES).unwrap())
                {
                    break button;
                }
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(20));
            };
            SendMessageW(window, 0, None, None);
            check_connection_selector(window, &state);
            let mut rect = windows::Win32::Foundation::RECT::default();
            windows::Win32::UI::WindowsAndMessaging::GetClientRect(window, &raw mut rect).unwrap();
            let dpi =
                i32::try_from(windows::Win32::UI::HiDpi::GetDpiForWindow(window).max(96)).unwrap();
            assert!(
                rect.bottom < 440 * dpi / 96,
                "idle window has unused vertical space"
            );
            let devices = GetDlgItem(Some(window), 1001).unwrap();
            assert!(!windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(devices).as_bool());
            SendMessageW(
                window,
                WM_COMMAND,
                Some(WPARAM(TOGGLE_DEVICES)),
                Some(LPARAM(toggle.0 as isize)),
            );
            let mut expanded = windows::Win32::Foundation::RECT::default();
            windows::Win32::UI::WindowsAndMessaging::GetClientRect(window, &raw mut expanded)
                .unwrap();
            assert!(expanded.bottom > rect.bottom);
            SendMessageW(
                window,
                WM_COMMAND,
                Some(WPARAM(TOGGLE_DEVICES)),
                Some(LPARAM(toggle.0 as isize)),
            );
            windows::Win32::UI::WindowsAndMessaging::GetClientRect(window, &raw mut expanded)
                .unwrap();
            assert_eq!(rect, expanded);
            PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap();
        }
        worker.join().unwrap().unwrap();
    }

    fn check_sidebar_geometry(window: HWND, reference: windows::Win32::Foundation::RECT) {
        use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
        let rect = |id| {
            let mut value = windows::Win32::Foundation::RECT::default();
            // SAFETY: this test owns all child windows and the output rectangle.
            unsafe {
                GetWindowRect(
                    GetDlgItem(Some(window), i32::try_from(id).unwrap()).unwrap(),
                    &raw mut value,
                )
                .unwrap();
            }
            value
        };
        for id in [DIAGNOSE, SETUP_CONNECTION, TOGGLE_DEVICES, CHECK_UPDATES] {
            let value = rect(id);
            assert_eq!(value.left, reference.left);
            assert_eq!(value.right, reference.right);
        }
        let first = rect(DOWNLOAD_CLIENT);
        let second = rect(TOGGLE_THEME);
        assert_eq!(first.left, reference.left);
        assert_eq!(second.right, reference.right);
        assert_eq!(first.right - first.left, second.right - second.left);
        assert!(second.left > first.right);
    }

    fn check_connection_selector(window: HWND, state: &UiState) {
        use windows::Win32::UI::WindowsAndMessaging::{
            CB_GETCOUNT, CB_GETCURSEL, CB_SETCURSEL, CB_SHOWDROPDOWN, WM_TIMER,
        };
        // SAFETY: this test owns the window and sends messages to its GUI thread.
        unsafe {
            let selector = GetDlgItem(Some(window), i32::try_from(CONNECTION).unwrap()).unwrap();
            let mut combo_rect = windows::Win32::Foundation::RECT::default();
            windows::Win32::UI::WindowsAndMessaging::GetWindowRect(selector, &raw mut combo_rect)
                .unwrap();
            check_sidebar_geometry(window, combo_rect);
            for id in [
                TOGGLE_DEVICES,
                REVOKE_DEVICE,
                DIAGNOSE,
                SETUP_CONNECTION,
                CHECK_UPDATES,
                DOWNLOAD_CLIENT,
                TOGGLE_THEME,
            ] {
                let button = GetDlgItem(Some(window), i32::try_from(id).unwrap()).unwrap();
                let mut rect = windows::Win32::Foundation::RECT::default();
                windows::Win32::UI::WindowsAndMessaging::GetWindowRect(button, &raw mut rect)
                    .unwrap();
                assert_eq!(rect.bottom - rect.top, combo_rect.bottom - combo_rect.top);
            }
            assert_eq!(SendMessageW(selector, CB_GETCOUNT, None, None).0, 2);
            state.health.lock().unwrap().lan = vec!["192.168.1.17".parse().unwrap()];
            SendMessageW(window, WM_TIMER, None, None);
            assert_eq!(SendMessageW(selector, CB_GETCURSEL, None, None).0, 0);
            assert!(connection::heading(state, "ready").starts_with("Wi-Fi: 192.168.1.17."));
            // The refresh timer must leave the open list alone until selection commits.
            SendMessageW(selector, CB_SHOWDROPDOWN, Some(WPARAM(1)), None);
            SendMessageW(selector, CB_SETCURSEL, Some(WPARAM(1)), None);
            SendMessageW(window, WM_TIMER, None, None);
            assert_eq!(SendMessageW(selector, CB_GETCURSEL, None, None).0, 1);
            SendMessageW(selector, CB_SHOWDROPDOWN, Some(WPARAM(0)), None);
            SendMessageW(
                window,
                WM_COMMAND,
                Some(WPARAM(CONNECTION | ((CBN_SELCHANGE as usize) << 16))),
                Some(LPARAM(selector.0 as isize)),
            );
            assert!(state.usb_mode.load(Ordering::Acquire));
            // Live adapter information, not usb-network.json, supplies the address.
            state.health.lock().unwrap().usb = vec!["192.168.42.2".parse().unwrap()];
            state.diagnostic.lock().unwrap().running = true;
            SendMessageW(window, WM_TIMER, None, None);
            assert_eq!(SendMessageW(selector, CB_GETCURSEL, None, None).0, 1);
            assert!(
                !windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(selector).as_bool()
            );
            SendMessageW(selector, CB_SETCURSEL, Some(WPARAM(0)), None);
            SendMessageW(
                window,
                WM_COMMAND,
                Some(WPARAM(CONNECTION | ((CBN_SELCHANGE as usize) << 16))),
                Some(LPARAM(selector.0 as isize)),
            );
            assert_eq!(SendMessageW(selector, CB_GETCURSEL, None, None).0, 1);
            assert!(state.usb_mode.load(Ordering::Acquire));
            let heading = connection::heading(state, "ready");
            assert!(heading.starts_with("USB: 192.168.42.2."));
            assert!(!heading.contains("192.168.1.17"));
            assert!(
                !windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(selector).as_bool()
            );
            state.usb_mode.store(false, Ordering::Release);
            state.diagnostic.lock().unwrap().running = false;
            SendMessageW(window, WM_TIMER, None, None);
            assert_eq!(SendMessageW(selector, CB_GETCURSEL, None, None).0, 0);
            assert!(connection::heading(state, "ready").starts_with("Wi-Fi: 192.168.1.17."));
            assert!(
                windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(selector).as_bool()
            );
        }
    }
}
