//! Owns the virtual display and injected input independently of the host process.

use std::{
    collections::BTreeMap,
    io::{self, BufRead, Write},
    thread,
    time::{Duration, Instant},
};

use andromon_capture::active_monitors;
use andromon_display::{ActiveVdd, MonitorRect, enumerate_monitors};
use andromon_input::{InputSession, MouseButton};
use andromon_net::InputEvent;
use serde::{Deserialize, Serialize};

const START_TIMEOUT: Duration = Duration::from_secs(15);
const INPUT_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Serialize, Deserialize)]
enum WorkerCommand {
    Logging {
        path: std::path::PathBuf,
        enabled: bool,
    },
    Open {
        created: bool,
    },
    Close,
    RefreshMonitor,
    Input(Vec<InputEvent>),
    ValidateMode {
        width: u32,
        height: u32,
        refresh: u32,
    },
    SetMode {
        width: u32,
        height: u32,
        refresh: u32,
    },
}

#[derive(Serialize, Deserialize)]
struct Request {
    target: String,
    command: WorkerCommand,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct WorkerMonitor {
    pub device_name: String,
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
    pub mirrored: bool,
}

mod broker;

pub fn sync_logging() -> Result<(), String> {
    broker::sync_logging()
}

/// One display lease on the shared cleanup/input broker.
pub struct SessionWorker {
    broker: std::sync::Arc<std::sync::Mutex<broker::Broker>>,
    target: String,
    pub monitor: WorkerMonitor,
    // Dropped after Close was acknowledged by the topology/input broker.
    hotplug: Option<andromon_display::HotplugMonitor>,
}
impl SessionWorker {
    pub fn target(&self) -> &str {
        &self.target
    }
    #[cfg(test)]
    pub fn spawn() -> io::Result<Self> {
        if let Ok(driver) = andromon_display::HotplugDriver::connect() {
            return Self::spawn_hotplug(
                &driver,
                windows::core::GUID::from_u128(0xa6d00000_0000_0000_0000_000000000003),
            );
        }
        let target = andromon_display::display_paths()?
            .into_iter()
            .find(|p| {
                p.available
                    && p.target_device_path
                        .to_ascii_uppercase()
                        .contains("DISPLAY#MTT1337#")
            })
            .ok_or_else(|| io::Error::other("VDD unavailable"))?;
        Self::spawn_for(&target.target_device_path)
    }
    pub fn spawn_for(target: &str) -> io::Result<Self> {
        Self::spawn_command(target, WorkerCommand::Open { created: false })
    }
    fn spawn_command(target: &str, command: WorkerCommand) -> io::Result<Self> {
        let broker = broker::shared()?;
        let monitor = broker
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?
            .exchange(target, command, START_TIMEOUT)
            .map_err(io::Error::other)?;
        Ok(Self {
            broker,
            target: target.to_owned(),
            monitor,
            hotplug: None,
        })
    }
    pub fn spawn_hotplug(
        driver: &std::sync::Arc<andromon_display::HotplugDriver>,
        identity: windows::core::GUID,
    ) -> io::Result<Self> {
        let monitor = driver.add(identity, 1280, 800, 60)?;
        let mut worker =
            Self::spawn_command(monitor.target(), WorkerCommand::Open { created: true })?;
        worker.hotplug = Some(monitor);
        worker.set_mode(1280, 800, 60).map_err(io::Error::other)?;
        Ok(worker)
    }
    fn exchange<T: serde::de::DeserializeOwned>(
        &self,
        command: WorkerCommand,
        timeout: Duration,
    ) -> Result<T, String> {
        self.broker
            .lock()
            .map_err(|e| e.to_string())?
            .exchange(&self.target, command, timeout)
    }
    pub fn input(&mut self, events: &[InputEvent]) -> Result<(), String> {
        self.exchange(WorkerCommand::Input(events.to_vec()), INPUT_TIMEOUT)
    }
    pub fn refresh_monitor(&mut self) -> Result<WorkerMonitor, String> {
        let monitor = self.exchange(WorkerCommand::RefreshMonitor, INPUT_TIMEOUT)?;
        self.monitor = monitor;
        Ok(self.monitor.clone())
    }
    pub fn validate_mode(&mut self, width: u32, height: u32, refresh: u32) -> Result<(), String> {
        if self.hotplug.is_some() {
            andromon_display::validate_session_mode(width, height, refresh)
                .map_err(|error| error.to_string())?;
            if self.refresh_monitor()?.mirrored {
                return Err("clone resolution belongs to the physical source".into());
            }
            // A missing enumerated mode can be installed as this GUID's preferred
            // mode by recreating only its monitor after the capture is stopped.
            return Ok(());
        }
        self.exchange(
            WorkerCommand::ValidateMode {
                width,
                height,
                refresh,
            },
            INPUT_TIMEOUT,
        )
    }
    pub fn set_mode(
        &mut self,
        width: u32,
        height: u32,
        refresh: u32,
    ) -> Result<WorkerMonitor, String> {
        let result = self.exchange(
            WorkerCommand::SetMode {
                width,
                height,
                refresh,
            },
            START_TIMEOUT,
        );
        self.monitor = match result {
            Ok(monitor) => monitor,
            Err(error) => {
                if self.hotplug.is_none() || self.refresh_monitor()?.mirrored {
                    return Err(error);
                }
                andromon_display::validate_session_mode(width, height, refresh)
                    .map_err(|error| error.to_string())?;
                self.recreate_mode(width, height, refresh)?
            }
        };
        Ok(self.monitor.clone())
    }

    fn recreate_mode(
        &mut self,
        width: u32,
        height: u32,
        refresh: u32,
    ) -> Result<WorkerMonitor, String> {
        self.exchange::<()>(WorkerCommand::Close, START_TIMEOUT)?;
        let monitor = self
            .hotplug
            .take()
            .ok_or("dynamic display lease is missing")?
            .replace_mode(width, height, refresh)
            .map_err(|error| error.to_string())?;
        monitor.target().clone_into(&mut self.target);
        self.hotplug = Some(monitor);
        let _: WorkerMonitor =
            self.exchange(WorkerCommand::Open { created: true }, START_TIMEOUT)?;
        // Persist even a matching preferred mode: the next monitor arrival must
        // not restore this target's stale Windows database mode.
        self.exchange(
            WorkerCommand::SetMode {
                width,
                height,
                refresh,
            },
            START_TIMEOUT,
        )
    }
}
impl Drop for SessionWorker {
    fn drop(&mut self) {
        if let Err(error) = self.exchange::<()>(WorkerCommand::Close, START_TIMEOUT) {
            andromon_log::event!("andromon: display lease cleanup: {error}");
        }
    }
}

fn read_line(reader: &mut impl BufRead) -> io::Result<String> {
    let mut line = Vec::new();
    // The local protocol still rejects oversized or truncated messages.
    let count = std::io::Read::take(&mut *reader, 64 * 1024 + 1).read_until(b'\n', &mut line)?;
    if count == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "session worker disconnected",
        ));
    }
    if count > 64 * 1024 || line.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid worker message",
        ));
    }
    String::from_utf8(line).map_err(io::Error::other)
}

fn write_reply(output: &mut impl Write, response: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *output, response).map_err(io::Error::other)?;
    output.write_all(b"\n")?;
    output.flush()
}

struct Screen {
    controls: LocalInput,
    display: ActiveVdd,
    monitor: WorkerMonitor,
}
impl Screen {
    fn open(target: &str, created: bool) -> io::Result<Self> {
        let display = if created {
            ActiveVdd::activate_created_for(target)?
        } else {
            ActiveVdd::activate_for(target)?
        };
        let monitor = wait_for_monitor(target, None)?;
        let controls = controls_for(&monitor)?;
        Ok(Self {
            controls,
            display,
            monitor,
        })
    }
    fn refresh(&mut self) -> io::Result<WorkerMonitor> {
        let monitor = current_monitor_info(self.display.target())?;
        if monitor != self.monitor {
            if monitor.device_name != self.monitor.device_name
                || monitor.mirrored != self.monitor.mirrored
            {
                self.controls
                    .input
                    .release_all()
                    .map_err(io::Error::other)?;
                self.controls = controls_for(&monitor)?;
            } else {
                self.controls
                    .input
                    .update_monitor(bounds_for(&monitor)?)
                    .map_err(io::Error::other)?;
            }
            self.monitor = monitor;
        }
        Ok(self.monitor.clone())
    }
}

pub fn run() -> io::Result<()> {
    let input = io::stdin();
    let mut input = input.lock();
    let mut output = io::stdout().lock();
    let mut screens = BTreeMap::<String, Screen>::new();
    while let Some(Request { target, command }) = read_request(&mut input)? {
        match command {
            WorkerCommand::Logging { path, enabled } => {
                configure_logging(&mut output, path, enabled)?;
            }
            WorkerCommand::Open { created } => {
                let result = open_screen(&mut screens, &target, created);
                write_reply(&mut output, &result)?;
            }
            WorkerCommand::Close => {
                drop(screens.remove(&target));
                write_reply(&mut output, &Ok::<(), String>(()))?;
            }
            command => {
                let Some(screen) = screens.get_mut(&target) else {
                    write_reply(
                        &mut output,
                        &Err::<(), String>("display lease closed".into()),
                    )?;
                    continue;
                };
                match command {
                    WorkerCommand::RefreshMonitor => {
                        write_reply(&mut output, &screen.refresh().map_err(|e| e.to_string()))?;
                    }
                    WorkerCommand::Input(events) => {
                        let result = screen.refresh().map_err(|e| e.to_string()).and_then(|_| {
                            if events.len() > 128 {
                                Err("too many input events".into())
                            } else {
                                screen.controls.apply(&events)
                            }
                        });
                        write_reply(&mut output, &result)?;
                    }
                    WorkerCommand::ValidateMode {
                        width,
                        height,
                        refresh,
                    } => {
                        let result = if screen.monitor.mirrored {
                            Err("clone resolution belongs to the physical source".to_owned())
                        } else {
                            screen
                                .display
                                .validate_mode(width, height, refresh)
                                .map_err(|e| e.to_string())
                        };
                        write_reply(&mut output, &result)?;
                    }
                    WorkerCommand::SetMode {
                        width,
                        height,
                        refresh,
                    } => {
                        let result = (|| -> Result<WorkerMonitor, String> {
                            screen
                                .controls
                                .input
                                .release_all()
                                .map_err(|e| e.to_string())?;
                            screen
                                .display
                                .set_mode(width, height, refresh)
                                .map_err(|e| e.to_string())?;
                            let monitor = wait_for_monitor(&target, Some((width, height)))
                                .map_err(|e| e.to_string())?;
                            screen.controls = controls_for(&monitor).map_err(|e| e.to_string())?;
                            screen.monitor = monitor.clone();
                            Ok(monitor)
                        })();
                        write_reply(&mut output, &result)?;
                    }
                    WorkerCommand::Open { .. }
                    | WorkerCommand::Close
                    | WorkerCommand::Logging { .. } => {
                        unreachable!()
                    }
                }
            }
        }
    }
    // Each Screen releases its own input before detaching its own target.
    drop(screens);
    Ok(())
}

fn open_screen(
    screens: &mut BTreeMap<String, Screen>,
    target: &str,
    created: bool,
) -> Result<WorkerMonitor, String> {
    match screens.entry(target.to_owned()) {
        std::collections::btree_map::Entry::Occupied(_) => Err("display already leased".to_owned()),
        std::collections::btree_map::Entry::Vacant(entry) => Screen::open(target, created)
            .map(|screen| {
                let monitor = screen.monitor.clone();
                entry.insert(screen);
                monitor
            })
            .map_err(|e| e.to_string()),
    }
}

fn read_request(input: &mut impl BufRead) -> io::Result<Option<Request>> {
    match read_line(input) {
        Ok(line) => serde_json::from_str(&line)
            .map(Some)
            .map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
        Err(error) => Err(error),
    }
}

fn configure_logging(
    output: &mut impl io::Write,
    path: std::path::PathBuf,
    enabled: bool,
) -> io::Result<()> {
    let result = andromon_log::configure(path, enabled)
        .map(|()| andromon_log::enabled())
        .map_err(|error| error.to_string());
    write_reply(output, &result)
}

fn controls_for(monitor: &WorkerMonitor) -> io::Result<LocalInput> {
    LocalInput::new(bounds_for(monitor)?)
}

fn bounds_for(monitor: &WorkerMonitor) -> io::Result<MonitorRect> {
    Ok(enumerate_monitors()
        .map_err(io::Error::other)?
        .into_iter()
        .find(|candidate| {
            candidate.device_name == monitor.device_name && (!candidate.primary || monitor.mirrored)
        })
        .ok_or_else(|| io::Error::other("VDD monitor is primary or its bounds are unavailable"))?
        .rect)
}

fn wait_for_monitor(target: &str, expected: Option<(u32, u32)>) -> io::Result<WorkerMonitor> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(monitor) = current_monitor_info(target)
            && expected.is_none_or(|size| size == (monitor.width, monitor.height))
        {
            return Ok(monitor);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other("activated VDD monitor is not available"));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn current_monitor_info(target: &str) -> io::Result<WorkerMonitor> {
    let source = andromon_display::session_source_for(target)?;
    let monitor = active_monitors()
        .map_err(io::Error::other)?
        .into_iter()
        .find(|monitor| monitor.device_name == source.device_name)
        .ok_or_else(|| io::Error::other("capture source is not enumerated by WGC"))?;
    let bounds = enumerate_monitors()
        .map_err(io::Error::other)?
        .into_iter()
        .find(|m| m.device_name == source.device_name)
        .ok_or_else(|| io::Error::other("VDD bounds missing"))?
        .rect;
    Ok(WorkerMonitor {
        left: bounds.left,
        top: bounds.top,
        device_name: monitor.device_name,
        width: monitor.width,
        height: monitor.height,
        refresh_hz: monitor.refresh_hz,
        mirrored: source.mirrored,
    })
}

struct LocalInput {
    input: InputSession,
    active_touch: Option<u32>,
}

impl LocalInput {
    fn new(rect: MonitorRect) -> io::Result<Self> {
        Ok(Self {
            input: InputSession::new(rect).map_err(io::Error::other)?,
            active_touch: None,
        })
    }

    fn apply(&mut self, events: &[InputEvent]) -> Result<(), String> {
        for event in events {
            match event {
                InputEvent::Touch { action, id, x, y } => {
                    match action.as_str() {
                        "down"
                            if self.active_touch.is_none()
                                && !self.input.is_pressed(MouseButton::Left) => {}
                        "move" | "up" | "cancel" if self.active_touch == Some(*id) => {}
                        "move" if self.active_touch.is_none() => {}
                        "up" | "cancel" if self.active_touch.is_none() => continue,
                        _ => return Err("invalid touch sequence".into()),
                    }
                    if action != "cancel" {
                        self.input
                            .move_pointer(*x, *y)
                            .map_err(|error| error.to_string())?;
                    }
                    match action.as_str() {
                        "down" => {
                            self.input
                                .set_button(MouseButton::Left, true)
                                .map_err(|error| error.to_string())?;
                            self.active_touch = Some(*id);
                        }
                        "up" | "cancel" => {
                            self.input
                                .set_button(MouseButton::Left, false)
                                .map_err(|error| error.to_string())?;
                            self.active_touch = None;
                        }
                        _ => {}
                    }
                }
                InputEvent::Button { btn, action } => {
                    let button = match btn.as_str() {
                        "left" => MouseButton::Left,
                        "right" => MouseButton::Right,
                        "middle" => MouseButton::Middle,
                        _ => return Err("unsupported button".into()),
                    };
                    if button == MouseButton::Left && self.active_touch.is_some() {
                        return Err("left button is held by an active touch".into());
                    }
                    self.input
                        .set_button(button, is_down(action)?)
                        .map_err(|error| error.to_string())?;
                }
                InputEvent::Scroll { dx, dy } => {
                    if !dx.is_finite() || !dy.is_finite() || dx.abs() > 1.0 || dy.abs() > 1.0 {
                        return Err("invalid scroll delta".into());
                    }
                    #[allow(clippy::cast_possible_truncation)]
                    let (horizontal, vertical) =
                        ((dx * 1200.0).round() as i32, (dy * 1200.0).round() as i32);
                    self.input
                        .scroll(horizontal, vertical)
                        .map_err(|error| error.to_string())?;
                }
                InputEvent::Key { vk, action } => self
                    .input
                    .set_key(*vk, is_down(action)?)
                    .map_err(|error| error.to_string())?,
            }
        }
        Ok(())
    }
}

fn is_down(action: &str) -> Result<bool, String> {
    match action {
        "down" => Ok(true),
        "up" => Ok(false),
        _ => Err("unsupported input action".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_truncated_and_oversized_worker_messages() {
        assert!(read_line(&mut &b"unterminated"[..]).is_err());
        assert!(read_line(&mut &vec![b'x'; 65537][..]).is_err());
        assert_eq!(read_line(&mut &b"[]\n"[..]).unwrap(), "[]\n");
    }

    #[test]
    #[ignore = "crash-test owner holding F24; external harness must terminate it and verify input/display cleanup"]
    fn owns_display_until_forced_termination() {
        let mut worker = SessionWorker::spawn().expect("start session worker");
        worker
            .input(&[InputEvent::Key {
                vk: 0x87,
                action: "down".into(),
            }])
            .expect("press test key F24");
        println!(
            "CRASH_PROBE_READY worker_pid={}",
            worker.broker.lock().unwrap().child.id()
        );
        io::stdout().flush().unwrap();
        // The external harness deliberately bypasses Drop to model a host crash.
        loop {
            thread::park();
        }
    }
}
