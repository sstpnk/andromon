//! Diagnostics are disabled until explicitly configured. Never pass PINs, tokens or keys here.
use std::{
    fmt,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_FILE: u64 = 256 * 1024;
const MAX_LINE: usize = 4096;
#[derive(Default)]
struct State {
    path: Option<PathBuf>,
    enabled: bool,
}
static STATE: OnceLock<Mutex<State>> = OnceLock::new();
fn state() -> &'static Mutex<State> {
    STATE.get_or_init(Mutex::default)
}

impl State {
    fn enable(&mut self, enabled: bool) -> io::Result<()> {
        if enabled {
            self.append(format_args!("diagnostic logging enabled"))?;
        }
        self.enabled = enabled;
        Ok(())
    }
    fn append(&self, message: fmt::Arguments<'_>) -> io::Result<()> {
        let path = self
            .path
            .as_ref()
            .ok_or_else(|| io::Error::other("diagnostic path is not configured"))?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        if file.metadata()?.len() >= MAX_FILE {
            file.set_len(0)?;
        }
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let mut line = format!("{time} pid={} {message}", std::process::id());
        if line.len() > MAX_LINE {
            let mut end = MAX_LINE;
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            line.truncate(end);
        }
        line.push('\n');
        file.write_all(line.as_bytes())
    }
    fn record(&self, message: fmt::Arguments<'_>) {
        if self.enabled {
            // Diagnostics must not interrupt capture, input or cleanup if storage becomes unavailable.
            let _ = self.append(message);
        }
    }
}

/// Configures a process. Disabled mode does not create its directory or file.
/// # Errors
/// Returns an error when an enabled log cannot be opened.
pub fn configure(path: PathBuf, enabled: bool) -> io::Result<()> {
    let mut state = state()
        .lock()
        .map_err(|error| io::Error::other(error.to_string()))?;
    state.enabled = false;
    state.path = Some(path);
    state.enable(enabled)
}
/// Changes logging without restarting this process.
/// # Errors
/// Returns an error when enabling an inaccessible log.
pub fn set_enabled(enabled: bool) -> io::Result<()> {
    state()
        .lock()
        .map_err(|error| io::Error::other(error.to_string()))?
        .enable(enabled)
}
/// Returns the actual logging state.
#[must_use]
pub fn enabled() -> bool {
    state().lock().is_ok_and(|state| state.enabled)
}
/// Returns the configured file path for the local child process.
#[must_use]
pub fn path() -> Option<PathBuf> {
    state().lock().ok()?.path.clone()
}
/// Writes one bounded record if logging is enabled; never writes to stdout/stderr.
pub fn record(message: fmt::Arguments<'_>) {
    if let Ok(state) = state().lock() {
        state.record(message);
    }
}
/// Avoids formatting diagnostic arguments when disabled.
#[macro_export]
macro_rules! event {($($arg:tt)*)=>{if $crate::enabled() {$crate::record(format_args!($($arg)*));}};}

#[cfg(test)]
mod tests {
    use super::*;
    fn location() -> PathBuf {
        static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        std::env::temp_dir()
            .join(format!(
                "andromon-log-{}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ))
            .join("diagnostics.log")
    }
    #[test]
    fn disabled_never_creates_files_and_stops_existing_writes() {
        let path = location();
        let mut log = State {
            path: Some(path.clone()),
            enabled: false,
        };
        log.enable(false).unwrap();
        log.record(format_args!("startup suppressed"));
        assert!(!path.parent().unwrap().exists());
        log.enable(true).unwrap();
        log.record(format_args!("session active"));
        let before = fs::read(&path).unwrap();
        assert!(String::from_utf8_lossy(&before).contains("session active"));
        log.enable(false).unwrap();
        log.record(format_args!("fatal suppressed"));
        assert_eq!(fs::read(&path).unwrap(), before);
        log.enable(true).unwrap();
        log.record(format_args!("resumed"));
        assert!(fs::read(&path).unwrap().len() > before.len());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
    #[test]
    fn records_are_bounded_and_invalid_storage_does_not_enable_logging() {
        let path = location();
        let mut log = State {
            path: Some(path.clone()),
            enabled: false,
        };
        log.enable(true).unwrap();
        for _ in 0..100 {
            log.record(format_args!("{}", "я".repeat(5000)));
        }
        assert!(fs::metadata(&path).unwrap().len() <= MAX_FILE + MAX_LINE as u64 + 1);
        assert!(String::from_utf8(fs::read(&path).unwrap()).is_ok());
        let mut broken = State {
            path: Some(path.join("unwritable.log")),
            enabled: false,
        };
        assert!(broken.enable(true).is_err());
        assert!(!broken.enabled);
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }
}
