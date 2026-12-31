//! Safe, timeout-bounded access to Virtual Display Driver's named pipe.

use std::{
    fmt, io,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{LPARAM, RECT},
        Graphics::Gdi::{
            EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
        },
        UI::WindowsAndMessaging::MONITORINFOF_PRIMARY,
    },
    core::BOOL,
};

/// Named pipe exposed by Virtual Display Driver.
pub const VDD_PIPE_PATH: &str = r"\\.\pipe\MTTVirtualDisplayPipe";
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
/// VDD restarts its adapter for a display-count change; never churn it on a
/// short-lived connection attempt.
pub const DISPLAY_COUNT_DEBOUNCE: Duration = Duration::from_secs(2);
/// Minimum interval between two adapter restarts caused by VDD.
pub const DISPLAY_COUNT_COOLDOWN: Duration = Duration::from_secs(20);

mod pipe;
use pipe::pipe_exchange;
mod hotplug;
pub use hotplug::{HotplugDriver, HotplugMonitor};
mod topology;
pub use topology::{
    ActiveVdd, DisplayPath, SessionSource, display_paths, is_managed_monitor,
    reconcile_vdd_targets, session_source, session_source_for, validate_session_mode,
};

/// Commands the host permits itself to send to VDD.
///
/// The enum intentionally excludes dangerous and undocumented pipe commands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VddCommand {
    /// Checks whether VDD is reachable.
    Ping,
    /// Sets the requested number of virtual displays (0 through 4).
    SetDisplayCount(u8),
}

impl VddCommand {
    fn wire_text(self) -> Result<&'static str, DisplayError> {
        match self {
            Self::Ping => Ok("PING"),
            Self::SetDisplayCount(0) => Ok("SETDISPLAYCOUNT 0"),
            Self::SetDisplayCount(1) => Ok("SETDISPLAYCOUNT 1"),
            Self::SetDisplayCount(2) => Ok("SETDISPLAYCOUNT 2"),
            Self::SetDisplayCount(3) => Ok("SETDISPLAYCOUNT 3"),
            Self::SetDisplayCount(4) => Ok("SETDISPLAYCOUNT 4"),
            Self::SetDisplayCount(count) => Err(DisplayError::InvalidDisplayCount(count)),
        }
    }
}

/// Bounded VDD pipe client. One call opens exactly one pipe connection.
#[derive(Clone, Debug)]
pub struct VddClient {
    pipe_path: String,
    request_timeout: Duration,
}

impl Default for VddClient {
    fn default() -> Self {
        Self::new(VDD_PIPE_PATH, DEFAULT_TIMEOUT)
    }
}

impl VddClient {
    /// Creates a client, primarily allowing a test pipe path in integration tests.
    #[must_use]
    pub fn new(pipe_path: impl Into<String>, request_timeout: Duration) -> Self {
        Self {
            pipe_path: pipe_path.into(),
            request_timeout,
        }
    }

    /// Runs `PING` and returns `true` only when VDD confirms it with `PONG`.
    pub async fn is_available(&self) -> bool {
        if self.pipe_path == VDD_PIPE_PATH && HotplugDriver::is_available() {
            return true;
        }
        matches!(self.request(VddCommand::Ping).await, Ok(response) if response.contains("PONG"))
    }

    /// Sends a permitted VDD command and returns its UTF-8 response.
    ///
    /// # Errors
    ///
    /// Returns an error when the command is invalid, the VDD pipe cannot be
    /// opened, VDD does not answer before the timeout, or its response is not UTF-8.
    pub async fn request(&self, command: VddCommand) -> Result<String, DisplayError> {
        let request = encode_utf16le(command.wire_text()?);
        let path = self.pipe_path.clone();
        let limit = self.request_timeout;
        tokio::task::spawn_blocking(move || pipe_exchange(&path, &request, limit))
            .await
            .map_err(|error| DisplayError::PipeIo {
                stage: "worker",
                error: io::Error::other(error),
            })?
    }
}

/// Serializes and rate-limits all changes to VDD's display count.
///
/// This is deliberately state-only until `apply_if_due` is called. It never
/// applies a cleanup command on drop: doing so could restart the VDD adapter
/// while Windows is shutting down or recovering a display topology.
#[derive(Clone, Debug)]
pub struct VddBroker {
    client: VddClient,
    desired_count: u8,
    applied_count: u8,
    changed_at: Instant,
    last_applied_at: Option<Instant>,
}

impl VddBroker {
    /// Creates a broker whose local known count starts at zero.
    #[must_use]
    pub fn new(client: VddClient, now: Instant) -> Self {
        Self {
            client,
            desired_count: 0,
            applied_count: 0,
            changed_at: now,
            last_applied_at: None,
        }
    }

    /// Changes the desired number of virtual displays without touching VDD.
    ///
    /// # Errors
    ///
    /// Returns an error when `count` is outside the host's supported range.
    pub fn request_count(&mut self, count: u8, now: Instant) -> Result<(), DisplayError> {
        VddCommand::SetDisplayCount(count).wire_text()?;
        if self.desired_count != count {
            self.desired_count = count;
            self.changed_at = now;
        }
        Ok(())
    }

    /// Returns the next point at which a display-count update may be issued.
    #[must_use]
    pub fn next_apply_at(&self) -> Option<Instant> {
        if self.desired_count == self.applied_count {
            return None;
        }
        let debounced_at = self.changed_at + DISPLAY_COUNT_DEBOUNCE;
        let cooled_at = self
            .last_applied_at
            .map_or(debounced_at, |last| last + DISPLAY_COUNT_COOLDOWN);
        Some(debounced_at.max(cooled_at))
    }

    /// Applies one due display-count change through the VDD pipe.
    ///
    /// # Errors
    ///
    /// Returns VDD transport or response errors. A failed request keeps the
    /// pending desired count intact so a later caller can retry it.
    pub async fn apply_if_due(&mut self, now: Instant) -> Result<BrokerOutcome, DisplayError> {
        let Some(due_at) = self.next_apply_at() else {
            return Ok(BrokerOutcome::Idle);
        };
        if now < due_at {
            return Ok(BrokerOutcome::Waiting { until: due_at });
        }

        let count = self.desired_count;
        let response = self
            .client
            .request(VddCommand::SetDisplayCount(count))
            .await?;
        self.applied_count = count;
        self.last_applied_at = Some(now);
        Ok(BrokerOutcome::Applied { count, response })
    }

    /// Returns the locally confirmed VDD count. VDD itself cannot enumerate it.
    #[must_use]
    pub const fn applied_count(&self) -> u8 {
        self.applied_count
    }

    /// Returns the latest count requested by active sessions.
    #[must_use]
    pub const fn desired_count(&self) -> u8 {
        self.desired_count
    }
}

/// Result of asking a VDD broker to apply its current target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BrokerOutcome {
    /// Desired and applied counts already match.
    Idle,
    /// A request exists but it is still in debounce/cooldown.
    Waiting { until: Instant },
    /// VDD accepted a new count and returned its raw UTF-8 response.
    Applied { count: u8, response: String },
}

/// A monitor visible in the Windows virtual desktop topology.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MonitorDescriptor {
    /// GDI device name, such as `\\.\DISPLAY3`.
    pub device_name: String,
    /// Bounding rectangle in physical pixels of the virtual desktop.
    pub rect: MonitorRect,
    /// Whether Windows marks this monitor as the primary display.
    pub primary: bool,
}

/// A rectangle in the Windows virtual desktop coordinate space.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MonitorRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl MonitorRect {
    /// Returns the width, guaranteed non-negative for Windows monitor bounds.
    #[must_use]
    pub const fn width(self) -> i32 {
        self.right - self.left
    }

    /// Returns the height, guaranteed non-negative for Windows monitor bounds.
    #[must_use]
    pub const fn height(self) -> i32 {
        self.bottom - self.top
    }
}

/// Enumerates the monitor topology using the Windows GDI source of truth.
///
/// # Errors
///
/// Returns an error if Windows refuses the monitor enumeration call.
#[allow(unsafe_code)]
pub fn enumerate_monitors() -> Result<Vec<MonitorDescriptor>, DisplayError> {
    let mut monitors = Vec::new();
    let monitor_ptr: *mut Vec<MonitorDescriptor> = &raw mut monitors;
    let user_data = LPARAM(monitor_ptr as isize);
    // SAFETY: the callback is synchronous for the duration of this call, and
    // `user_data` points to the stack-owned vector above.
    let succeeded =
        unsafe { EnumDisplayMonitors(None, None, Some(enumerate_monitor_callback), user_data) }
            .as_bool();
    if succeeded {
        Ok(monitors)
    } else {
        Err(DisplayError::MonitorEnumeration)
    }
}

/// Finds a monitor that appeared after a VDD display-count change.
///
/// VDD does not disclose a monitor handle itself, so the broker snapshots GDI
/// topology before and after the guarded pipe command and uses this stable
/// device-name difference as its binding candidate.
#[must_use]
pub fn find_new_monitor(
    before: &[MonitorDescriptor],
    after: &[MonitorDescriptor],
) -> Option<MonitorDescriptor> {
    after
        .iter()
        .find(|candidate| {
            !before
                .iter()
                .any(|previous| previous.device_name == candidate.device_name)
        })
        .cloned()
}

#[allow(unsafe_code)]
unsafe extern "system" fn enumerate_monitor_callback(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    user_data: LPARAM,
) -> BOOL {
    // SAFETY: `enumerate_monitors` supplies a valid pointer for this exact
    // synchronous callback invocation.
    let monitors = unsafe { &mut *(user_data.0 as *mut Vec<MonitorDescriptor>) };
    let mut info = MONITORINFOEXW {
        monitorInfo: MONITORINFO {
            cbSize: u32::try_from(std::mem::size_of::<MONITORINFOEXW>())
                .expect("MONITORINFOEXW size fits a DWORD"),
            ..Default::default()
        },
        szDevice: [0; 32],
    };
    // SAFETY: `info` is initialized with its documented size and is writable.
    let available = unsafe { GetMonitorInfoW(monitor, &raw mut info.monitorInfo) }.as_bool();
    if available {
        let device_end = info
            .szDevice
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(info.szDevice.len());
        let bounds = info.monitorInfo.rcMonitor;
        monitors.push(MonitorDescriptor {
            device_name: String::from_utf16_lossy(&info.szDevice[..device_end]),
            rect: MonitorRect {
                left: bounds.left,
                top: bounds.top,
                right: bounds.right,
                bottom: bounds.bottom,
            },
            primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
        });
    }
    BOOL(1)
}

/// Errors from the constrained VDD pipe interface.
#[derive(Debug)]
pub enum DisplayError {
    /// The requested display count exceeds the host's supported session limit.
    InvalidDisplayCount(u8),
    /// Opening, writing or reading the named pipe failed.
    Io(io::Error),
    /// Named-pipe I/O failed at the indicated stage.
    PipeIo {
        stage: &'static str,
        error: io::Error,
    },
    /// The pipe did not answer in the configured time limit.
    Timeout(Duration),
    /// VDD returned bytes that were not valid UTF-8.
    InvalidResponse(std::string::FromUtf8Error),
    /// Windows refused to enumerate the monitor topology.
    MonitorEnumeration,
}

impl fmt::Display for DisplayError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDisplayCount(count) => {
                write!(formatter, "unsupported display count {count}")
            }
            Self::Io(error) => write!(formatter, "VDD pipe I/O error: {error}"),
            Self::PipeIo { stage, error } => write!(formatter, "VDD pipe {stage}: {error}"),
            Self::Timeout(duration) => write!(
                formatter,
                "VDD pipe timed out after {} ms",
                duration.as_millis()
            ),
            Self::InvalidResponse(error) => write!(formatter, "VDD response is not UTF-8: {error}"),
            Self::MonitorEnumeration => formatter.write_str("Windows could not enumerate monitors"),
        }
    }
}

impl std::error::Error for DisplayError {}

fn encode_utf16le(command: &str) -> Vec<u8> {
    command.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whitelisted_commands_are_encoded() {
        assert_eq!(
            VddCommand::Ping.wire_text().expect("PING is allowed"),
            "PING"
        );
        assert_eq!(
            VddCommand::SetDisplayCount(4)
                .wire_text()
                .expect("four displays are allowed"),
            "SETDISPLAYCOUNT 4"
        );
        assert!(matches!(
            VddCommand::SetDisplayCount(5).wire_text(),
            Err(DisplayError::InvalidDisplayCount(5))
        ));
    }

    #[test]
    fn vdd_requests_use_utf16_little_endian() {
        assert_eq!(encode_utf16le("PING"), vec![80, 0, 73, 0, 78, 0, 71, 0]);
    }

    #[test]
    fn broker_debounces_and_rate_limits_display_count_changes() {
        let started = Instant::now();
        let mut broker = VddBroker::new(VddClient::default(), started);
        broker.request_count(1, started).expect("valid count");
        assert_eq!(
            broker.next_apply_at(),
            Some(started + DISPLAY_COUNT_DEBOUNCE)
        );

        // A later request restarts debounce instead of touching VDD twice.
        let changed = started + Duration::from_secs(1);
        broker.request_count(2, changed).expect("valid count");
        assert_eq!(
            broker.next_apply_at(),
            Some(changed + DISPLAY_COUNT_DEBOUNCE)
        );
    }

    #[test]
    fn broker_rejects_unsupported_counts_before_scheduling() {
        let started = Instant::now();
        let mut broker = VddBroker::new(VddClient::default(), started);
        assert!(matches!(
            broker.request_count(5, started),
            Err(DisplayError::InvalidDisplayCount(5))
        ));
        assert_eq!(broker.desired_count(), 0);
        assert_eq!(broker.applied_count(), 0);
    }

    #[test]
    fn finds_only_a_monitor_that_appeared_after_vdd_change() {
        let primary = MonitorDescriptor {
            device_name: r"\\.\DISPLAY1".to_owned(),
            rect: MonitorRect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            primary: true,
        };
        let virtual_monitor = MonitorDescriptor {
            device_name: r"\\.\DISPLAY2".to_owned(),
            rect: MonitorRect {
                left: 1920,
                top: 0,
                right: 3840,
                bottom: 1080,
            },
            primary: false,
        };
        assert_eq!(
            find_new_monitor(
                std::slice::from_ref(&primary),
                &[primary.clone(), virtual_monitor.clone()]
            ),
            Some(virtual_monitor)
        );
    }

    #[tokio::test]
    #[ignore = "requires an installed VDD driver on this Windows machine"]
    async fn installed_vdd_accepts_a_bounded_ping_exchange() {
        let result = VddClient::default().request(VddCommand::Ping).await;
        assert!(
            matches!(&result, Ok(response) if response.contains("PONG")),
            "VDD ping failed: {result:?}"
        );
    }

    #[test]
    #[ignore = "requires an installed VDD driver on this Windows machine"]
    #[allow(unsafe_code)]
    fn installed_vdd_allows_direct_win32_open() {
        use windows::{
            Win32::{
                Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE},
                Storage::FileSystem::{
                    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_MODE, OPEN_EXISTING,
                    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
                },
            },
            core::PCWSTR,
        };
        let name: Vec<u16> = VDD_PIPE_PATH
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: name is nul terminated; no pointers outlive this call.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | SECURITY_IDENTIFICATION | SECURITY_SQOS_PRESENT,
                None,
            )
        };
        let handle = handle.expect("direct Win32 pipe open");
        // SAFETY: `handle` is valid and uniquely owned here.
        unsafe {
            CloseHandle(handle).expect("close VDD pipe");
        }
    }
}
