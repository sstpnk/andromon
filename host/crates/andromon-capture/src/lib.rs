//! Windows Graphics Capture integration for the host.

use std::{error::Error, fmt};

use windows_capture::{
    capture::{CaptureControl, Context, GraphicsCaptureApiHandler},
    frame::Frame,
    graphics_capture_api::InternalCaptureControl,
    monitor::Monitor,
    settings::{
        ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
        MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
    },
};

/// A capture-ready monitor reported by Windows Graphics Capture.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActiveMonitor {
    pub device_name: String,
    pub friendly_name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
}

/// Lists active Windows monitors and their capture device names.
///
/// # Errors
///
/// Returns an error if Windows cannot enumerate monitors or read a GDI name.
pub fn active_monitors() -> Result<Vec<ActiveMonitor>, CaptureError> {
    Monitor::enumerate()
        .map_err(|error| CaptureError(error.to_string()))?
        .into_iter()
        .map(|monitor| {
            Ok(ActiveMonitor {
                device_name: monitor
                    .device_name()
                    .map_err(|error| CaptureError(error.to_string()))?,
                friendly_name: monitor.name().unwrap_or_default(),
                width: monitor
                    .width()
                    .map_err(|error| CaptureError(error.to_string()))?,
                height: monitor
                    .height()
                    .map_err(|error| CaptureError(error.to_string()))?,
                refresh_hz: monitor
                    .refresh_rate()
                    .map_err(|error| CaptureError(error.to_string()))?,
            })
        })
        .collect()
}

/// A consumer of frames delivered on the capture thread.
///
/// A frame's texture is valid for this callback. Consumers that need to keep
/// pixels past the callback must copy them to their own Direct3D texture.
pub trait FrameSink: Send + 'static {
    /// Handles one frame of the selected monitor.
    ///
    /// # Errors
    ///
    /// Returning an error ends capture and propagates it to the capture session.
    fn on_frame(&mut self, frame: &mut Frame) -> Result<(), Box<dyn Error + Send + Sync>>;

    /// Called when Windows closes the underlying capture item.
    fn on_closed(&mut self) {}
}

struct Handler {
    sink: Box<dyn FrameSink>,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = Box<dyn FrameSink>;
    type Error = Box<dyn Error + Send + Sync>;

    fn new(context: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            sink: context.flags,
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        self.sink.on_frame(frame)
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        self.sink.on_closed();
        Ok(())
    }
}

/// A running capture worker bound to one Windows GDI monitor name.
pub struct CaptureSession {
    control: Option<CaptureControl<Handler, Box<dyn Error + Send + Sync>>>,
}

impl CaptureSession {
    /// Starts capturing the active monitor whose GDI name matches `device_name`.
    ///
    /// # Errors
    ///
    /// Returns an error if Windows cannot enumerate the monitor or initialize WGC.
    pub fn start(device_name: &str, sink: Box<dyn FrameSink>) -> Result<Self, CaptureError> {
        let monitors = Monitor::enumerate().map_err(|error| CaptureError(error.to_string()))?;
        let monitor = monitors
            .into_iter()
            .find(|monitor| monitor.device_name().is_ok_and(|name| name == device_name))
            .ok_or_else(|| CaptureError(format!("monitor not found: {device_name}")))?;
        let settings = Settings::new(
            monitor,
            CursorCaptureSettings::WithCursor,
            DrawBorderSettings::Default,
            SecondaryWindowSettings::Default,
            MinimumUpdateIntervalSettings::Default,
            DirtyRegionSettings::Default,
            ColorFormat::Bgra8,
            sink,
        );
        let control = Handler::start_free_threaded(settings)
            .map_err(|error| CaptureError(error.to_string()))?;
        Ok(Self {
            control: Some(control),
        })
    }

    /// Stops the capture worker and releases the monitor capture session.
    ///
    /// # Errors
    ///
    /// Returns an error if the worker could not stop or its frame handler failed.
    pub fn stop(mut self) -> Result<(), CaptureError> {
        self.control
            .take()
            .ok_or_else(|| CaptureError("capture session already stopped".to_owned()))?
            .stop()
            .map_err(|error| CaptureError(error.to_string()))
    }

    /// Reports whether Windows has ended the capture worker.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.control
            .as_ref()
            .is_none_or(CaptureControl::is_finished)
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        if let Some(control) = self.control.take() {
            let _ = control.stop();
        }
    }
}

/// Failure while selecting a monitor or controlling Windows Graphics Capture.
#[derive(Debug)]
pub struct CaptureError(String);

impl CaptureError {
    /// Describes a capture configuration or runtime failure.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for CaptureError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Error for CaptureError {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    struct FirstFrame(mpsc::SyncSender<(u32, u32)>);

    #[test]
    #[ignore = "requires an interactive Windows graphics session"]
    fn reports_active_monitor_names_and_dimensions() {
        let monitors = active_monitors().expect("enumerate active monitors");
        for monitor in &monitors {
            println!(
                "{} | {} | {}x{} @ {}",
                monitor.device_name,
                monitor.friendly_name,
                monitor.width,
                monitor.height,
                monitor.refresh_hz
            );
        }
        assert!(
            !monitors.is_empty(),
            "no active monitors in this process desktop"
        );
    }

    impl FrameSink for FirstFrame {
        fn on_frame(&mut self, frame: &mut Frame) -> Result<(), Box<dyn Error + Send + Sync>> {
            let _ = self.0.try_send((frame.width(), frame.height()));
            Ok(())
        }
    }

    #[test]
    #[ignore = "requires an active VDD monitor and an interactive Windows graphics session"]
    fn captures_a_frame_from_the_virtual_monitor() {
        let monitor = Monitor::enumerate()
            .expect("enumerate monitors")
            .into_iter()
            .find(|monitor| monitor.name().is_ok_and(|name| name.contains("VDD")))
            .expect("an active VDD monitor is required");
        let device_name = monitor.device_name().expect("VDD GDI name");
        let (sender, receiver) = mpsc::sync_channel(1);
        let session = CaptureSession::start(&device_name, Box::new(FirstFrame(sender)))
            .expect("start WGC capture");
        let frame = receiver.recv_timeout(Duration::from_secs(10));
        session.stop().expect("stop WGC capture");
        let (width, height) = frame.expect("receive a frame within ten seconds");
        assert!(width > 0 && height > 0);
    }
}
