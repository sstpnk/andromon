//! PC mouse forwarding is scoped to the authenticated VDD and the Android UI bounds.
#![allow(unsafe_code)]
use andromon_display::MonitorRect;
use andromon_net::{UiLayout, UiPointer};
use std::{
    cell::RefCell,
    collections::VecDeque,
    io,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, KillTimer, MSG, MSLLHOOKSTRUCT,
        PostThreadMessageW, SetTimer, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
        WH_MOUSE_LL, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_TIMER,
    },
};

struct Shared {
    layout: Option<UiLayout>,
    updated: Instant,
    events: VecDeque<UiPointer>,
}
struct HookState {
    target: String,
    shared: Arc<Mutex<Shared>>,
    bounds: Option<MonitorRect>,
    pressed: bool,
    #[cfg(test)]
    injected: bool,
}
thread_local! { static HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) }; }

pub struct MouseBridge {
    shared: Arc<Mutex<Shared>>,
    thread: Option<thread::JoinHandle<()>>,
    id: u32,
}

impl MouseBridge {
    #[cfg(test)]
    pub fn new() -> io::Result<Self> {
        let target = andromon_display::display_paths()?
            .into_iter()
            .find(|p| {
                p.active
                    && p.target_device_path
                        .to_ascii_uppercase()
                        .contains("DISPLAY#MTT1337#")
            })
            .ok_or_else(|| io::Error::other("VDD unavailable"))?;
        Self::new_for(&target.target_device_path)
    }
    pub fn new_for(target: &str) -> io::Result<Self> {
        let target = target.to_owned();
        let shared = Arc::new(Mutex::new(Shared {
            layout: None,
            updated: Instant::now(),
            events: VecDeque::new(),
        }));
        let worker = Arc::clone(&shared);
        let (ready, result) = mpsc::sync_channel(1);
        let thread = thread::spawn(move || {
            // SAFETY: the hook and timer live entirely on this thread's message loop.
            let result = (|| unsafe {
                let module = GetModuleHandleW(None).map_err(io::Error::other)?;
                let hook =
                    SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), Some(HINSTANCE(module.0)), 0)
                        .map_err(io::Error::other)?;
                HOOK.with(|slot| {
                    *slot.borrow_mut() = Some(HookState {
                        target,
                        shared: worker,
                        bounds: None,
                        pressed: false,
                        #[cfg(test)]
                        injected: std::env::var_os("ANDROMON_TEST_MOUSE").is_some(),
                    });
                });
                let timer = SetTimer(None, 1, 200, None);
                if timer == 0 {
                    let _ = UnhookWindowsHookEx(hook);
                    return Err(io::Error::last_os_error());
                }
                refresh();
                let _ = ready.send(Ok(GetCurrentThreadId()));
                let mut message = MSG::default();
                while GetMessageW(&raw mut message, None, 0, 0).0 > 0 {
                    if message.message == WM_TIMER {
                        refresh();
                    } else {
                        let _ = TranslateMessage(&raw const message);
                        DispatchMessageW(&raw const message);
                    }
                }
                let _ = KillTimer(None, timer);
                let _ = UnhookWindowsHookEx(hook);
                HOOK.with(|slot| *slot.borrow_mut() = None);
                Ok(())
            })();
            if let Err(error) = result {
                let _ = ready.send(Err(error));
            }
        });
        let id = result
            .recv_timeout(Duration::from_secs(3))
            .map_err(io::Error::other)??;
        Ok(Self {
            shared,
            thread: Some(thread),
            id,
        })
    }
    pub fn configure(&self, layout: UiLayout) -> Result<(), String> {
        let mut shared = self.shared.lock().map_err(|error| error.to_string())?;
        shared.layout = Some(layout);
        shared.updated = Instant::now();
        Ok(())
    }
    pub fn poll(&self) -> Option<UiPointer> {
        self.shared.lock().ok()?.events.pop_front()
    }
}
impl Drop for MouseBridge {
    fn drop(&mut self) {
        // SAFETY: id belongs to the hook thread, whose timer already created its queue.
        unsafe {
            let _ = PostThreadMessageW(self.id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn refresh() {
    let target = HOOK.with(|slot| slot.borrow().as_ref().map(|state| state.target.clone()));
    let bounds = target
        .and_then(|target| andromon_display::session_source_for(&target).ok())
        .filter(|source| !source.mirrored)
        .and_then(|source| {
            andromon_display::enumerate_monitors()
                .ok()?
                .into_iter()
                .find(|monitor| monitor.device_name == source.device_name && !monitor.primary)
                .map(|monitor| monitor.rect)
        });
    HOOK.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.bounds = bounds;
        }
    });
}

fn coordinates(bounds: MonitorRect, x: i32, y: i32) -> (f64, f64, bool) {
    let inside = x >= bounds.left && x < bounds.right && y >= bounds.top && y < bounds.bottom;
    (
        f64::from(x - bounds.left) / f64::from((bounds.right - bounds.left - 1).max(1)),
        f64::from(y - bounds.top) / f64::from((bounds.bottom - bounds.top - 1).max(1)),
        inside,
    )
}
fn hits(layout: UiLayout, x: f64, y: f64) -> bool {
    layout.modal || x >= layout.left && x <= layout.right && y >= layout.top && y <= layout.bottom
}

unsafe extern "system" fn mouse(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    // SAFETY: a nonnegative low-level hook code supplies an MSLLHOOKSTRUCT for this callback.
    if code < 0 {
        return unsafe { CallNextHookEx(None, code, message, data) };
    }
    let event = unsafe { &*(data.0 as *const MSLLHOOKSTRUCT) };
    let swallowed = HOOK.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(state) = slot.as_mut() else {
            return false;
        };
        #[cfg(not(test))]
        let accept_injected = false;
        #[cfg(test)]
        let accept_injected = state.injected;
        if event.flags & 1 != 0 && !accept_injected {
            return false;
        }
        let Ok(mut shared) = state.shared.lock() else {
            return false;
        };
        let Ok(kind) = u32::try_from(message.0) else {
            return false;
        };
        let Some(bounds) = state.bounds else {
            return false;
        };
        let (x, y, inside) = coordinates(bounds, event.pt.x, event.pt.y);
        let layout = shared
            .layout
            .filter(|_| shared.updated.elapsed() < Duration::from_secs(6));
        let hit = inside && layout.is_some_and(|layout| hits(layout, x, y));
        let action = match kind {
            WM_LBUTTONDOWN if hit => {
                state.pressed = true;
                "down"
            }
            WM_LBUTTONUP if state.pressed => {
                state.pressed = false;
                "up"
            }
            WM_MOUSEMOVE
                if state.pressed || inside && layout.is_some_and(|layout| layout.modal) =>
            {
                "move"
            }
            WM_MOUSEWHEEL if hit && layout.is_some_and(|layout| layout.modal) => "wheel",
            _ => return false,
        };
        let pointer = UiPointer {
            action,
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
            wheel: f64::from(
                u16::try_from(event.mouseData >> 16)
                    .unwrap_or(0)
                    .cast_signed(),
            ) / 120.0,
        };
        if action == "move"
            && shared
                .events
                .back()
                .is_some_and(|previous| previous.action == "move")
        {
            shared.events.pop_back();
        }
        if shared.events.len() >= 64 {
            shared.events.clear();
            state.pressed = false;
            shared.events.push_back(UiPointer {
                action: "cancel",
                x: pointer.x,
                y: pointer.y,
                wheel: 0.0,
            });
        } else {
            shared.events.push_back(pointer);
        }
        true
    });
    if swallowed {
        LRESULT(1)
    } else {
        unsafe { CallNextHookEx(None, code, message, data) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "moves the cursor only over an owned test VDD and checks the real low-level hook"]
    fn pc_mouse_controls_only_vdd_overlay() {
        use windows::Win32::{
            Foundation::POINT,
            UI::{
                Input::KeyboardAndMouse::{
                    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
                    MOUSEINPUT, SendInput,
                },
                WindowsAndMessaging::{GetCursorPos, SetCursorPos},
            },
        };
        struct Restore(POINT);
        impl Drop for Restore {
            fn drop(&mut self) {
                unsafe {
                    let _ = SetCursorPos(self.0.x, self.0.y);
                }
            }
        }
        assert!(std::env::var_os("ANDROMON_TEST_MOUSE").is_some());
        let before = andromon_display::enumerate_monitors().unwrap();
        let guard = andromon_display::ActiveVdd::activate().unwrap();
        let pattern = crate::soak::Pattern::start().unwrap();
        let source = andromon_display::session_source().unwrap();
        assert!(!source.mirrored);
        let bounds = andromon_display::enumerate_monitors()
            .unwrap()
            .into_iter()
            .find(|monitor| monitor.device_name == source.device_name)
            .unwrap()
            .rect;
        let bridge = MouseBridge::new().unwrap();
        bridge
            .configure(UiLayout {
                left: 0.0,
                top: 0.0,
                right: 0.2,
                bottom: 0.2,
                modal: false,
            })
            .unwrap();
        let mut previous = POINT::default();
        // SAFETY: all injected clicks remain inside our test pattern, and the cursor is restored on panic too.
        unsafe {
            GetCursorPos(&raw mut previous).unwrap();
            let _restore = Restore(previous);
            SetCursorPos(
                bounds.left + bounds.width() / 10,
                bounds.top + bounds.height() / 10,
            )
            .unwrap();
            let clicks = [MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP].map(|flags| INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            });
            assert_eq!(
                SendInput(
                    &clicks,
                    i32::try_from(std::mem::size_of::<INPUT>()).unwrap()
                ),
                2
            );
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut actions = Vec::new();
            while actions.len() < 2 {
                if let Some(event) = bridge.poll()
                    && (event.action == "down" || event.action == "up")
                {
                    assert!((event.x - 0.1).abs() < 0.01);
                    actions.push(event.action);
                }
                assert!(
                    Instant::now() < deadline,
                    "PC mouse hook did not forward click"
                );
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(actions, vec!["down", "up"]);
        }
        drop(bridge);
        drop(pattern);
        drop(guard);
        assert_eq!(before, andromon_display::enumerate_monitors().unwrap());
        println!("PC_MOUSE_OVERLAY_AND_CLEANUP=passed");
    }
    #[test]
    fn negative_desktop_coordinates_map_only_inside_owned_monitor() {
        let bounds = MonitorRect {
            left: -1280,
            top: 200,
            right: 0,
            bottom: 1000,
        };
        let (x, y, inside) = coordinates(bounds, -1280, 200);
        assert_eq!((x, y, inside), (0.0, 0.0, true));
        assert!(!coordinates(bounds, 0, 500).2);
        let layout = UiLayout {
            left: 0.0,
            top: 0.8,
            right: 0.1,
            bottom: 1.0,
            modal: false,
        };
        assert!(hits(layout, 0.05, 0.9));
        assert!(!hits(layout, 0.5, 0.9));
    }
}
