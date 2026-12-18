//! Capture-to-H.264 pipeline with bounded buffering.

use std::{
    error::Error,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    time::{Duration, Instant},
};

use andromon_capture::{CaptureError, CaptureSession, FrameSink};
#[cfg(test)]
use andromon_encode::SoftwareEncoder;
use andromon_encode::VideoEncoder;
use andromon_proto::video::VideoFrame;
use windows_capture::frame::Frame;

/// A capture and encode worker feeding a bounded queue of H.264 frames.
pub struct VideoStream {
    capture: CaptureSession,
    frames: Receiver<VideoFrame>,
    timeline: VideoTimeline,
    keyframe: Arc<AtomicBool>,
    backend: Arc<Mutex<String>>,
}

/// A session's monotonic clock and frame sequence, retained across encoder restarts.
#[derive(Clone)]
pub struct VideoTimeline(Arc<Timeline>);

struct Timeline {
    epoch: Instant,
    sequence: AtomicU32,
}

impl VideoStream {
    /// Starts capturing the named monitor and encoding with the given bitrate and FPS.
    ///
    /// # Errors
    ///
    /// Returns an error when the monitor cannot be selected or capture cannot start.
    pub fn start(
        device_name: &str,
        bitrate_bps: u32,
        fps: u32,
        dimensions: (u32, u32),
    ) -> Result<Self, CaptureError> {
        Self::start_with_timeline(
            device_name,
            bitrate_bps,
            fps,
            VideoTimeline(Arc::new(Timeline {
                epoch: Instant::now(),
                sequence: AtomicU32::new(0),
            })),
            dimensions,
        )
    }

    /// Starts capture while retaining the current session's timestamps and frame numbering.
    ///
    /// # Errors
    /// Returns an error when the monitor, capture settings or encoder are unavailable.
    pub fn start_with_timeline(
        device_name: &str,
        bitrate_bps: u32,
        fps: u32,
        timeline: VideoTimeline,
        dimensions: (u32, u32),
    ) -> Result<Self, CaptureError> {
        if !(1..=120).contains(&fps) {
            return Err(CaptureError::new("capture FPS must be in 1..=120"));
        }
        let (sender, frames) = mpsc::sync_channel(2);
        let keyframe = Arc::new(AtomicBool::new(false));
        let backend = Arc::new(Mutex::new("Starting encoder".to_owned()));
        let sink = EncoderSink {
            sender,
            encoder: None,
            has_output: false,
            backend: Arc::clone(&backend),
            dimensions: None,
            expected_dimensions: dimensions,
            bitrate_bps,
            fps,
            timeline: timeline.clone(),
            needs_keyframe: false,
            pacer: FramePacer::new(fps),
            keyframe: Arc::clone(&keyframe),
        };
        let capture = CaptureSession::start(device_name, Box::new(sink))?;
        Ok(Self {
            capture,
            frames,
            timeline,
            keyframe,
            backend,
        })
    }

    /// Reports the actual selected encoder, including fallback.
    #[must_use]
    pub fn encoder_name(&self) -> String {
        self.backend
            .lock()
            .map_or_else(|_| "Unknown encoder".into(), |backend| backend.clone())
    }

    /// Receives encoded frames. The consumer must drain the queue promptly.
    #[must_use]
    pub const fn frames(&self) -> &Receiver<VideoFrame> {
        &self.frames
    }

    /// Local monotonic origin for the encoded frame timestamps, useful for host diagnostics.
    #[must_use]
    pub fn capture_epoch(&self) -> Instant {
        self.timeline.0.epoch
    }

    /// Retains the current session's monotonic video timeline for a new encoder.
    #[must_use]
    pub fn timeline(&self) -> VideoTimeline {
        self.timeline.clone()
    }

    /// Requests an IDR for the next captured frame.
    pub fn request_keyframe(&self) {
        self.keyframe.store(true, Ordering::Release);
    }

    /// Reports closure or invalidation of the current WGC capture item.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.capture.is_finished()
    }

    /// Stops capture and releases its worker.
    ///
    /// # Errors
    ///
    /// Returns an error if the capture thread or encoder callback failed.
    pub fn stop(self) -> Result<(), CaptureError> {
        self.capture.stop()
    }
}

struct EncoderSink {
    sender: SyncSender<VideoFrame>,
    encoder: Option<VideoEncoder>,
    has_output: bool,
    backend: Arc<Mutex<String>>,
    dimensions: Option<(u32, u32)>,
    expected_dimensions: (u32, u32),
    bitrate_bps: u32,
    fps: u32,
    timeline: VideoTimeline,
    needs_keyframe: bool,
    pacer: FramePacer,
    keyframe: Arc<AtomicBool>,
}

struct FramePacer {
    interval: Duration,
    next: Option<Instant>,
}

impl FramePacer {
    fn new(fps: u32) -> Self {
        Self {
            interval: Duration::from_secs_f64(1.0 / f64::from(fps)),
            next: None,
        }
    }

    fn accept(&mut self, now: Instant) -> bool {
        let target = self.next.unwrap_or(now);
        if now < target {
            return false;
        }
        let next = target + self.interval;
        self.next = Some(if now.saturating_duration_since(next) >= self.interval {
            now + self.interval
        } else {
            next
        });
        true
    }
}

impl FrameSink for EncoderSink {
    fn on_frame(&mut self, frame: &mut Frame) -> Result<(), Box<dyn Error + Send + Sync>> {
        let now = Instant::now();
        if !self.pacer.accept(now) {
            return Ok(());
        }
        let dimensions = (frame.width(), frame.height());
        // WGC may deliver the old frame-pool size briefly after a display mode change.
        if self.dimensions.is_none() && dimensions != self.expected_dimensions {
            return Ok(());
        }
        if self
            .dimensions
            .is_some_and(|previous| previous != dimensions)
        {
            return Err("display dimensions changed; restart capture".into());
        }
        if self.dimensions != Some(dimensions) {
            self.encoder = Some(VideoEncoder::new(
                dimensions.0 as usize,
                dimensions.1 as usize,
                self.bitrate_bps,
                self.fps,
            )?);
            self.dimensions = Some(dimensions);
            self.needs_keyframe = true;
        }
        let encoder = self.encoder.as_mut().ok_or("encoder unavailable")?;
        if self.needs_keyframe || self.keyframe.swap(false, Ordering::AcqRel) {
            encoder.request_keyframe();
        }
        let pts_ns = u64::try_from(self.timeline.0.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let mut pixels = frame.buffer()?;
        let stride = pixels.row_pitch() as usize;
        let previous = encoder.name().to_owned();
        let packet = encoder.encode_bgra(pixels.as_raw_buffer(), stride, pts_ns)?;
        let name = encoder.name().to_owned();
        if let Ok(mut backend) = self.backend.lock() {
            backend.clone_from(&name);
        }
        if previous != name && self.has_output {
            return Err("encoder backend changed; restart capture".into());
        }
        if let Some(mut encoded) = packet {
            encoded.sequence = self.timeline.0.sequence.fetch_add(1, Ordering::Relaxed);
            match self.sender.try_send(encoded) {
                Ok(()) => {
                    self.needs_keyframe = false;
                    self.has_output = true;
                }
                Err(TrySendError::Full(_)) => self.needs_keyframe = true,
                Err(TrySendError::Disconnected(_)) => {
                    return Err("video consumer disconnected".into());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use andromon_net::media::{MediaConnection, VideoMetadata};
    use andromon_proto::{
        Channel, Frame, FrameDecoder, TYPE_CONTROL_JSON, TYPE_VIDEO_FRAME, TYPE_VIDEO_META,
    };
    use andromon_security::HostTls;
    use andromon_trust::HostIdentity;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use openh264::formats::YUVSource;
    use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
    use std::{fs, path::PathBuf, process, sync::Arc};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };
    use tokio_rustls::TlsConnector;

    #[test]
    fn frame_pacing_keeps_thirty_fps_when_capture_updates_slightly_faster() {
        let start = Instant::now();
        let mut pacer = FramePacer::new(30);
        let accepted = (0..1000)
            .filter(|index| pacer.accept(start + Duration::from_micros(index * 31_250)))
            .count();
        // A 32 Hz source must not be reduced to 16 Hz by resetting its deadline after every frame.
        assert!(
            (935..=940).contains(&accepted),
            "accepted {accepted} frames"
        );
    }

    #[tokio::test]
    async fn synthetic_frame_crosses_tls_media_socket_and_decodes() {
        let data_dir =
            PathBuf::from("target").join(format!("andromon-stream-tls-{}", process::id()));
        let identity = HostIdentity::load_or_create(&data_dir).unwrap();
        let tls = HostTls::from_identity(&identity, "127.0.0.1".parse().unwrap()).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(tls.certificate().clone()).unwrap();
        let connector = TlsConnector::from(Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        ));
        let acceptor = tls.acceptor();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let secret = "ba".repeat(32);
        let server_secret = secret.clone();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let tls_socket = acceptor.accept(socket).await.unwrap();
            let mut media = MediaConnection::bind(tls_socket, &server_secret)
                .await
                .unwrap();
            let mut encoder = SoftwareEncoder::new(64, 64, 500_000, 30).unwrap();
            let frame = encoder
                .encode_bgra(&vec![128; 64 * 64 * 4], 64 * 4, 42)
                .unwrap()
                .unwrap();
            let sps = frame
                .nal_units
                .iter()
                .find(|nal| nal[0] & 0x1f == 7)
                .unwrap();
            let pps = frame
                .nal_units
                .iter()
                .find(|nal| nal[0] & 0x1f == 8)
                .unwrap();
            media
                .send_metadata(&VideoMetadata {
                    encoder: "OpenH264 (software)".into(),
                    mirrored: false,
                    codec: "h264".into(),
                    profile: "baseline".into(),
                    level: "auto".into(),
                    w: 64,
                    h: 64,
                    sar: "1:1".into(),
                    fps: 30,
                    bitrate_kbps: 500,
                    sps_b64: STANDARD.encode(sps),
                    pps_b64: STANDARD.encode(pps),
                })
                .await
                .unwrap();
            media.send(&frame.to_frame().unwrap()).await.unwrap();
            media.shutdown().await.unwrap();
        });
        let socket = TcpStream::connect(address).await.unwrap();
        let mut client = connector
            .connect(
                ServerName::try_from("localhost").unwrap().to_owned(),
                socket,
            )
            .await
            .unwrap();
        let binding = format!("{{\"t\":\"media_bind\",\"session_id\":\"{secret}\"}}");
        let request = Frame::new(Channel::Media, TYPE_CONTROL_JSON, binding.into_bytes()).unwrap();
        client
            .write_all(&request.encode(Channel::Media).unwrap())
            .await
            .unwrap();
        let mut bytes = Vec::new();
        client.read_to_end(&mut bytes).await.unwrap();
        let frames = FrameDecoder::new(Channel::Media).push(&bytes).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].message_type, TYPE_VIDEO_META);
        assert_eq!(frames[1].message_type, TYPE_VIDEO_FRAME);
        let payload = &frames[1].payload;
        assert_eq!(u64::from_be_bytes(payload[..8].try_into().unwrap()), 42);
        let count = u16::from_be_bytes(payload[13..15].try_into().unwrap());
        let mut position = 15;
        let mut annex_b = Vec::new();
        for _ in 0..count {
            let len =
                u32::from_be_bytes(payload[position..position + 4].try_into().unwrap()) as usize;
            position += 4;
            annex_b.extend_from_slice(&[0, 0, 0, 1]);
            annex_b.extend_from_slice(&payload[position..position + len]);
            position += len;
        }
        let mut decoder = openh264::decoder::Decoder::new().unwrap();
        let picture = decoder.decode(&annex_b).unwrap().unwrap();
        assert_eq!(picture.dimensions(), (64, 64));
        server.await.unwrap();
        fs::remove_dir_all(data_dir).unwrap();
    }
}
