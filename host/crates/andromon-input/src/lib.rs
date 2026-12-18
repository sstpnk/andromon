//! Windows mouse input scoped to a captured monitor and one client session.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt, mem,
    sync::{Mutex, OnceLock},
};

use andromon_display::MonitorRect;
use windows::Win32::UI::{
    Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
        KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE,
        MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
        MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
        MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, VIRTUAL_KEY,
    },
    WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    },
};

/// A mouse button controlled by a client session.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum HeldInput {
    Button(MouseButton),
    Key(u16),
}

fn shared_input(
    input: HeldInput,
    down: bool,
    send: impl FnOnce() -> Result<(), InputError>,
) -> Result<(), InputError> {
    static HELD: OnceLock<Mutex<BTreeMap<HeldInput, usize>>> = OnceLock::new();
    let mut held = HELD
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .map_err(|_| InputError::Rejected)?;
    let count = held.get(&input).copied().unwrap_or(0);
    if (down && count == 0) || (!down && count <= 1) {
        send()?;
    }
    if down {
        held.insert(input, count + 1);
    } else if count > 1 {
        held.insert(input, count - 1);
    } else {
        held.remove(&input);
    }
    Ok(())
}

/// Mouse state owned by one authenticated client session.
pub struct InputSession {
    monitor: MonitorRect,
    pressed: BTreeSet<MouseButton>,
    keys: BTreeSet<u16>,
}

impl InputSession {
    /// Updates display bounds without releasing keys held by this client.
    ///
    /// # Errors
    /// Returns an error when the new rectangle has no positive area.
    pub fn update_monitor(&mut self, monitor: MonitorRect) -> Result<(), InputError> {
        if monitor.right <= monitor.left || monitor.bottom <= monitor.top {
            return Err(InputError::InvalidRectangle);
        }
        self.monitor = monitor;
        Ok(())
    }
    /// Returns whether this session currently holds a button.
    #[must_use]
    pub fn is_pressed(&self, button: MouseButton) -> bool {
        self.pressed.contains(&button)
    }

    /// Creates a session bound to the captured monitor's physical-pixel rectangle.
    ///
    /// # Errors
    ///
    /// Returns an error when the monitor rectangle has no positive area.
    pub fn new(monitor: MonitorRect) -> Result<Self, InputError> {
        if monitor.right <= monitor.left || monitor.bottom <= monitor.top {
            return Err(InputError::InvalidRectangle);
        }
        Ok(Self {
            monitor,
            pressed: BTreeSet::new(),
            keys: BTreeSet::new(),
        })
    }

    /// Moves the pointer to normalized coordinates in this session's monitor.
    ///
    /// # Errors
    ///
    /// Returns an error for non-finite coordinates, invalid desktop bounds or a rejected input.
    pub fn move_pointer(&self, x: f64, y: f64) -> Result<(), InputError> {
        let desktop = virtual_desktop();
        let (x, y) = map_to_virtual_desktop(self.monitor, desktop, x, y)?;
        send_mouse(
            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            x,
            y,
        )
    }

    /// Changes one mouse button and remembers it for disconnect cleanup.
    ///
    /// # Errors
    ///
    /// Returns an error if Windows rejects the input event.
    pub fn set_button(&mut self, button: MouseButton, down: bool) -> Result<(), InputError> {
        if self.pressed.contains(&button) == down {
            return Ok(());
        }
        shared_input(HeldInput::Button(button), down, || {
            send_mouse(button_flags(button, down), 0, 0)
        })?;
        if down {
            self.pressed.insert(button);
        } else {
            self.pressed.remove(&button);
        }
        Ok(())
    }

    /// Sends a Windows virtual-key event, tracking pressed keys for cleanup.
    ///
    /// # Errors
    /// Rejects invalid virtual-key codes and events Windows cannot inject.
    pub fn set_key(&mut self, key: u16, down: bool) -> Result<(), InputError> {
        if !(1..=254).contains(&key) {
            return Err(InputError::InvalidKey);
        }
        if self.keys.contains(&key) == down {
            return Ok(());
        }
        shared_input(HeldInput::Key(key), down, || send_key(key, down))?;
        if down {
            self.keys.insert(key);
        } else {
            self.keys.remove(&key);
        }
        Ok(())
    }

    /// Sends signed wheel deltas, in Windows wheel units (120 per notch).
    ///
    /// # Errors
    /// Returns an error when Windows rejects an input event.
    pub fn scroll(&self, horizontal: i32, vertical: i32) -> Result<(), InputError> {
        if vertical != 0 {
            send_wheel(MOUSEEVENTF_WHEEL, vertical)?;
        }
        if horizontal != 0 {
            send_wheel(MOUSEEVENTF_HWHEEL, horizontal)?;
        }
        Ok(())
    }

    /// Releases the buttons still owned by this session.
    ///
    /// # Errors
    ///
    /// Returns an error if Windows rejects a release; remaining buttons stay tracked.
    pub fn release_all(&mut self) -> Result<(), InputError> {
        let mut failure = None;
        for button in self.pressed.clone() {
            if let Err(error) = self.set_button(button, false) {
                failure.get_or_insert(error);
            }
        }
        for key in self.keys.clone() {
            if let Err(error) = self.set_key(key, false) {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

impl Drop for InputSession {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}

/// Maps monitor-relative coordinates to Windows' absolute virtual desktop range.
///
/// # Errors
///
/// Returns an error for non-finite values or invalid rectangles.
pub fn map_to_virtual_desktop(
    monitor: MonitorRect,
    desktop: MonitorRect,
    x: f64,
    y: f64,
) -> Result<(i32, i32), InputError> {
    if !x.is_finite() || !y.is_finite() {
        return Err(InputError::InvalidCoordinates);
    }
    let mw = f64::from(monitor.right) - f64::from(monitor.left);
    let mh = f64::from(monitor.bottom) - f64::from(monitor.top);
    let dw = f64::from(desktop.right) - f64::from(desktop.left);
    let dh = f64::from(desktop.bottom) - f64::from(desktop.top);
    if mw <= 0.0 || mh <= 0.0 || dw <= 1.0 || dh <= 1.0 {
        return Err(InputError::InvalidRectangle);
    }
    let px = f64::from(monitor.left) + x.clamp(0.0, 1.0) * (mw - 1.0);
    let py = f64::from(monitor.top) + y.clamp(0.0, 1.0) * (mh - 1.0);
    let absolute_x = ((px - f64::from(desktop.left)) * 65535.0 / (dw - 1.0))
        .round()
        .clamp(0.0, 65535.0);
    let absolute_y = ((py - f64::from(desktop.top)) * 65535.0 / (dh - 1.0))
        .round()
        .clamp(0.0, 65535.0);
    #[allow(clippy::cast_possible_truncation)]
    Ok((absolute_x as i32, absolute_y as i32))
}

fn button_flags(button: MouseButton, down: bool) -> MOUSE_EVENT_FLAGS {
    match (button, down) {
        (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
        (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
        (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    }
}

#[allow(unsafe_code)]
fn virtual_desktop() -> MonitorRect {
    // SAFETY: these four system metrics take no pointers and have no side effects.
    unsafe {
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        MonitorRect {
            left,
            top,
            right: left.saturating_add(GetSystemMetrics(SM_CXVIRTUALSCREEN)),
            bottom: top.saturating_add(GetSystemMetrics(SM_CYVIRTUALSCREEN)),
        }
    }
}

#[allow(unsafe_code)]
fn send_mouse(flags: MOUSE_EVENT_FLAGS, dx: i32, dy: i32) -> Result<(), InputError> {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let size = i32::try_from(mem::size_of::<INPUT>()).map_err(|_| InputError::Rejected)?;
    // SAFETY: `input` is a fully initialized INPUT_MOUSE and remains valid for the call.
    if unsafe { SendInput(&[input], size) } == 1 {
        Ok(())
    } else {
        Err(InputError::Rejected)
    }
}

#[allow(unsafe_code)]
fn send_key(key: u16, down: bool) -> Result<(), InputError> {
    let extended = matches!(
        key,
        0x21..=0x28 | 0x2d | 0x2e | 0x5b | 0x5c | 0x6f | 0xa3 | 0xa5
    );
    let flags = (if down {
        KEYBD_EVENT_FLAGS::default()
    } else {
        KEYEVENTF_KEYUP
    }) | if extended {
        KEYEVENTF_EXTENDEDKEY
    } else {
        KEYBD_EVENT_FLAGS::default()
    };
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(key),
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let size = i32::try_from(mem::size_of::<INPUT>()).map_err(|_| InputError::Rejected)?;
    // SAFETY: the INPUT_KEYBOARD structure is fully initialized.
    if unsafe { SendInput(&[input], size) } == 1 {
        Ok(())
    } else {
        Err(InputError::Rejected)
    }
}

#[allow(unsafe_code)]
fn send_wheel(flags: MOUSE_EVENT_FLAGS, delta: i32) -> Result<(), InputError> {
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                mouseData: delta.cast_unsigned(),
                ..Default::default()
            },
        },
    };
    let size = i32::try_from(mem::size_of::<INPUT>()).map_err(|_| InputError::Rejected)?;
    // SAFETY: the INPUT_MOUSE structure is fully initialized.
    if unsafe { SendInput(&[input], size) } == 1 {
        Ok(())
    } else {
        Err(InputError::Rejected)
    }
}

/// An input event could not be mapped or delivered.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum InputError {
    InvalidCoordinates,
    InvalidRectangle,
    InvalidKey,
    Rejected,
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCoordinates => f.write_str("non-finite pointer coordinates"),
            Self::InvalidRectangle => f.write_str("invalid monitor or virtual desktop bounds"),
            Self::InvalidKey => f.write_str("invalid Windows virtual key"),
            Self::Rejected => f.write_str("Windows rejected the input event"),
        }
    }
}
impl std::error::Error for InputError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_virtual_keys_are_rejected_without_injecting_input() {
        let rect = MonitorRect {
            left: 0,
            top: 0,
            right: 100,
            bottom: 100,
        };
        let mut session = InputSession::new(rect).unwrap();
        assert_eq!(session.set_key(0, true), Err(InputError::InvalidKey));
        assert_eq!(session.set_key(255, true), Err(InputError::InvalidKey));
    }

    #[test]
    fn maps_a_monitor_left_of_the_primary_and_clamps_to_its_edges() {
        let desktop = MonitorRect {
            left: -1920,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let monitor = MonitorRect {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        assert_eq!(
            map_to_virtual_desktop(monitor, desktop, -1.0, 0.0),
            Ok((0, 0))
        );
        let (x, y) = map_to_virtual_desktop(monitor, desktop, 2.0, 1.0).unwrap();
        assert_eq!(x, 32759);
        assert_eq!(y, 65535);
        assert_eq!(
            map_to_virtual_desktop(monitor, desktop, f64::NAN, 0.0),
            Err(InputError::InvalidCoordinates)
        );
    }
}
