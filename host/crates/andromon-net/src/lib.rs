//! TCP control-channel server for the andromon host.
//!
//! This crate owns socket I/O and delegates wire framing to `andromon-proto`.
//! It implements the discovery-independent control state machine through
//! pairing and token authentication. Media readiness remains the host app's
//! responsibility because it depends on the Windows display pipeline.

use std::{
    collections::VecDeque,
    io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use andromon_proto::{Channel, Frame, FrameDecoder, TYPE_CONTROL_JSON};
use andromon_security::HostTls;
use andromon_trust::{AuthResult, PairingError, TrustStore};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};

pub mod media;
mod udp;

/// Protocol version accepted by this host.
pub const PROTOCOL_VERSION: u32 = 1;
const READ_BUFFER_SIZE: usize = 8 * 1024;

/// A control or media socket supporting asynchronous bidirectional I/O.
pub trait ConnectionStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> ConnectionStream for T {}

/// Immutable details announced during a control-channel handshake.
#[derive(Clone)]
pub struct HostInfo {
    /// Stable eight-hex-character host identifier.
    pub host_id: String,
    /// Human-readable host name.
    pub host_name: String,
    /// Whether the virtual display is available right now.
    pub virtual_display_available: bool,
    /// Maximum concurrent client sessions.
    pub max_sessions: u8,
    trust: Option<Arc<Mutex<TrustStore>>>,
    pairing_presenter: Option<Arc<dyn PairingPresenter>>,
    session_factory: Option<Arc<dyn SessionFactory>>,
}

impl HostInfo {
    /// Creates a host description for the control handshake.
    #[must_use]
    pub fn new(host_id: String, host_name: String, virtual_display_available: bool) -> Self {
        Self {
            host_id,
            host_name,
            virtual_display_available,
            max_sessions: 4,
            trust: None,
            pairing_presenter: None,
            session_factory: None,
        }
    }

    /// Adds the shared persistent trust store used by TCP control sessions.
    #[must_use]
    pub fn with_trust_store(mut self, trust: Arc<Mutex<TrustStore>>) -> Self {
        self.trust = Some(trust);
        self
    }

    /// Adds the local presentation surface for a pairing code.
    ///
    /// The host refuses pairing when no presenter is installed, because sending
    /// the code to the client would defeat the proof-of-presence ceremony.
    #[must_use]
    pub fn with_pairing_presenter(mut self, presenter: Arc<dyn PairingPresenter>) -> Self {
        self.pairing_presenter = Some(presenter);
        self
    }

    /// Installs the host's session allocator after the media pipeline is ready.
    #[must_use]
    pub fn with_session_factory(mut self, factory: Arc<dyn SessionFactory>) -> Self {
        self.session_factory = Some(factory);
        self
    }

    fn is_paired(&self, client_id: Option<&str>) -> bool {
        let Some(client_id) = client_id else {
            return false;
        };
        self.trust
            .as_ref()
            .and_then(|trust| trust.lock().ok().map(|store| store.is_paired(client_id)))
            .unwrap_or(false)
    }
}

/// Local-only presentation of a pairing request and its six-digit code.
///
/// A desktop UI can implement this with a dialog; the development executable
/// currently supplies a console presenter. The code is deliberately excluded
/// from all network serializable types.
pub trait PairingPresenter: Send + Sync {
    /// Displays the code to a human physically present at the host.
    fn present(&self, request: &PairingPresentation);

    /// Removes the local code after pairing succeeds or expires.
    fn clear(&self, _binding: u64) {}
}

/// Sensitive local-only data needed to approve a pairing request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PairingPresentation {
    pub device_name: String,
    pub client_id: String,
    pub code: String,
    pub ttl_seconds: u64,
    /// Internal challenge identity, never sent to the client.
    pub binding: u64,
}

/// A session resource held until the control socket closes.
pub trait SessionLease: Send {
    /// Returns false when local management has cancelled this session.
    fn is_active(&self) -> bool {
        true
    }
    /// Returns connection parameters for the allocated session.
    fn info(&self) -> SessionInfo;
    /// Permits a media connection for this authenticated session.
    ///
    /// # Errors
    ///
    /// Returns an error when the session is no longer available.
    fn start_media(&mut self) -> Result<(), String>;
    /// Requests TCP video recovery on the existing authenticated media channel.
    fn fallback_media(&mut self) {}
    /// Applies a bounded batch of input belonging to this session.
    ///
    /// # Errors
    ///
    /// Returns an error when the input is invalid or Windows rejects it.
    fn input(&mut self, events: &[InputEvent]) -> Result<(), String>;

    /// Applies a display mode and restarts the encoder on the existing media connection.
    ///
    /// # Errors
    /// Returns an error if the requested mode or session state is unsupported.
    fn change_mode(
        &mut self,
        _width: u32,
        _height: u32,
        _refresh: u32,
    ) -> Result<SessionMode, String> {
        Err("mode changes are unavailable".into())
    }

    /// Applies client quality limits.
    ///
    /// # Errors
    /// Returns an error when the limits or session state are invalid.
    fn quality(&mut self, _bitrate_kbps: u32, _fps: u32) -> Result<SessionVideo, String> {
        Err("quality changes are unavailable".into())
    }

    /// Applies a manual profile or enables feedback-based quality within these limits.
    /// # Errors
    /// Returns an error when the requested limits are unsupported.
    fn quality_mode(
        &mut self,
        bitrate_kbps: u32,
        fps: u32,
        _automatic: bool,
    ) -> Result<SessionVideo, String> {
        self.quality(bitrate_kbps, fps)
    }

    /// Supplies bounded decoder/network feedback for this authenticated session.
    fn feedback(&mut self, _stats: ClientStats) {}

    /// Publishes the local Android UI hit area for this session.
    /// # Errors
    /// Returns an error when geometry is invalid or local mouse capture is unavailable.
    fn configure_ui(&mut self, _layout: UiLayout) -> Result<(), String> {
        Ok(())
    }

    /// Takes the next locally captured mouse event for the authenticated client.
    fn poll_ui(&mut self) -> Option<UiPointer> {
        None
    }

    /// Requests decoder recovery with a new IDR frame.
    ///
    /// # Errors
    /// Returns an error when no active media connection exists.
    fn keyframe(&mut self) -> Result<(), String> {
        Err("keyframe requests are unavailable".into())
    }
}

/// Input messages accepted for an authenticated monitor session.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "k")]
pub enum InputEvent {
    #[serde(rename = "touch")]
    Touch {
        action: String,
        id: u32,
        x: f64,
        y: f64,
    },
    #[serde(rename = "button")]
    Button { btn: String, action: String },
    #[serde(rename = "scroll")]
    Scroll { dx: f64, dy: f64 },
    #[serde(rename = "key")]
    Key { vk: u16, action: String },
}

/// Creates resources for an authenticated client.
pub trait SessionFactory: Send + Sync {
    /// Allocates a capture and media session.
    ///
    /// # Errors
    ///
    /// Returns an error when the monitor, capture or media pipeline is unavailable.
    fn start(&self, client_id: &str) -> Result<Box<dyn SessionLease>, SessionStartError>;
}

/// Distinguishes an occupied display pool from a preparation failure.
#[derive(Debug)]
pub enum SessionStartError {
    /// The client already has a lease or the pool has no free target.
    Busy,
    /// Display/capture/encoder setup failed.
    Unavailable(String),
}
impl From<String> for SessionStartError {
    fn from(message: String) -> Self {
        Self::Unavailable(message)
    }
}
impl From<&str> for SessionStartError {
    fn from(message: &str) -> Self {
        Self::Unavailable(message.to_owned())
    }
}
impl std::fmt::Display for SessionStartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => f.write_str("display pool is busy"),
            Self::Unavailable(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for SessionStartError {}

/// Actual video parameters returned only after a session is allocated.
#[derive(Clone, Debug, Serialize)]
pub struct SessionInfo {
    pub session_id: String,
    pub mport: u16,
    pub mode: SessionMode,
    pub video: SessionVideo,
}

/// Captured monitor dimensions and refresh rate.
#[derive(Clone, Debug, Serialize)]
pub struct SessionMode {
    pub w: u32,
    pub h: u32,
    pub refresh: u32,
    #[serde(rename = "virtual")]
    pub virtual_display: bool,
}

/// Encoder parameters selected for this session.
#[derive(Clone, Debug, Serialize)]
pub struct SessionVideo {
    pub codec: String,
    pub profile: String,
    pub fps: u32,
    pub bitrate_kbps: u32,
}

/// Serves control sessions until the listener is dropped or an accept error occurs.
///
/// Each accepted connection is handled independently. Malformed client frames
/// receive a protocol error where possible and then have their socket closed.
///
/// # Errors
///
/// Returns an I/O error if accepting a new TCP connection fails.
pub async fn serve_forever(listener: TcpListener, host: HostInfo) -> io::Result<()> {
    loop {
        let (stream, _) = listener.accept().await?;
        let connection_host = host.clone();
        tokio::spawn(async move {
            let _ = handle_connection(stream, connection_host).await;
        });
    }
}

/// Serves TLS-protected control sessions using the persistent host identity.
///
/// # Errors
///
/// Returns an error when the TCP listener fails to accept a connection.
pub async fn serve_tls_forever(
    listener: TcpListener,
    host: HostInfo,
    tls: &HostTls,
) -> io::Result<()> {
    let acceptor = tls.acceptor();
    loop {
        let (socket, _) = listener.accept().await?;
        let connection_host = host.clone();
        let connection_acceptor = acceptor.clone();
        tokio::spawn(async move {
            if let Ok(Ok(stream)) =
                timeout(Duration::from_secs(5), connection_acceptor.accept(socket)).await
            {
                let _ = handle_connection(stream, connection_host).await;
            }
        });
    }
}

/// Accepts a single connection. Exposed for integration and process-level tests.
///
/// # Errors
///
/// Returns an I/O error if reading from or writing to the connection fails.
#[allow(clippy::too_many_lines)]
pub async fn handle_connection(
    stream: impl ConnectionStream + 'static,
    host: HostInfo,
) -> io::Result<()> {
    let mut connection = ControlConnection::new(stream);
    let result = run_control_session(&mut connection, host).await;
    let _ = timeout(Duration::from_secs(2), connection.stream.shutdown()).await;
    result
}

#[allow(clippy::too_many_lines)]
async fn run_control_session(connection: &mut ControlConnection, host: HostInfo) -> io::Result<()> {
    if !accept_hello(connection, &host).await? {
        return Ok(());
    }

    let mut pairing_binding = None;
    let mut session: Option<Box<dyn SessionLease>> = None;
    let mut cancellation_check = tokio::time::interval(Duration::from_millis(16));
    let mut last_activity = Instant::now();
    loop {
        let frame = next_control_frame(
            connection,
            &mut session,
            &mut cancellation_check,
            last_activity,
        )
        .await?;
        let Some(frame) = frame else {
            break;
        };
        if session.as_ref().is_some_and(|lease| !lease.is_active()) {
            return Ok(());
        }
        if frame.message_type != TYPE_CONTROL_JSON {
            return connection.write_error(0, "E_FRAME").await;
        }
        let Ok(message) = serde_json::from_slice::<MessageType>(&frame.payload) else {
            return connection.write_error(0, "E_FRAME").await;
        };
        match message.message_type.as_str() {
            "pair_request" => {
                pairing_binding = None;
                handle_pair_request(connection, &host, &frame.payload, &mut pairing_binding)
                    .await?;
            }
            "pair_confirm" => {
                if let Some(binding) = pairing_binding {
                    handle_pair_confirm(connection, &host, &frame.payload, binding).await?;
                } else {
                    connection
                        .write_error(message.message_id, "E_PAIR_REQUEST")
                        .await?;
                }
            }
            "auth" => {
                session = handle_auth_request(
                    connection,
                    &host,
                    session.take(),
                    &frame.payload,
                    message.message_id,
                )
                .await?;
            }
            "start_media" if session.is_some() => {
                handle_start_media(connection, session.as_mut(), message.message_id).await?;
            }
            "stop_media" if session.is_some() => {
                session = None;
            }
            "media_fallback" if session.is_some() => {
                session.as_mut().unwrap().fallback_media();
            }
            "mode_request" | "quality" if session.is_some() => {
                session = handle_video_request(
                    connection,
                    session.take(),
                    &frame.payload,
                    message.message_id,
                )
                .await?;
            }
            "cmd" if session.is_some() => {
                if handle_command(
                    connection,
                    session.as_mut(),
                    &frame.payload,
                    message.message_id,
                )
                .await?
                {
                    return Ok(());
                }
            }
            "stats" if session.is_some() => {
                if let Ok(stats) = serde_json::from_slice::<ClientStats>(&frame.payload)
                    && stats.valid()
                {
                    session.as_mut().unwrap().feedback(stats);
                } else {
                    connection
                        .write_error(message.message_id, "E_FRAME")
                        .await?;
                }
            }
            "ui_layout" if session.is_some() => {
                let accepted = serde_json::from_slice::<UiLayout>(&frame.payload)
                    .ok()
                    .filter(UiLayout::valid)
                    .is_some_and(|layout| session.as_mut().unwrap().configure_ui(layout).is_ok());
                if !accepted {
                    connection
                        .write_error(message.message_id, "E_INPUT")
                        .await?;
                }
            }
            "ping" if session.is_some() => {
                let incoming: serde_json::Value =
                    serde_json::from_slice(&frame.payload).map_err(to_io_error)?;
                connection.write_json(&serde_json::json!({"t":"pong", "mid":1, "re":message.message_id, "ts":incoming.get("ts")})).await?;
            }
            "input" if session.is_some() => {
                session = handle_input(
                    connection,
                    session.take(),
                    &frame.payload,
                    message.message_id,
                )
                .await?;
            }
            _ => return connection.write_error(message.message_id, "E_FRAME").await,
        }
        last_activity = Instant::now();
    }
    Ok(())
}

async fn handle_auth_request(
    connection: &mut ControlConnection,
    host: &HostInfo,
    lease: Option<Box<dyn SessionLease>>,
    payload: &[u8],
    mid: u64,
) -> io::Result<Option<Box<dyn SessionLease>>> {
    if lease.is_some() {
        connection.write_error(mid, "E_STATE").await?;
        Ok(lease)
    } else {
        handle_auth(connection, host, payload).await
    }
}

async fn handle_start_media(
    connection: &mut ControlConnection,
    lease: Option<&mut Box<dyn SessionLease>>,
    mid: u64,
) -> io::Result<()> {
    if lease.is_none_or(|lease| lease.start_media().is_err()) {
        connection.write_error(mid, "E_NOT_READY").await
    } else {
        connection
            .write_json(&serde_json::json!({"t":"media_ready","mid":1,"re":mid}))
            .await
    }
}

async fn next_control_frame(
    connection: &mut ControlConnection,
    session: &mut Option<Box<dyn SessionLease>>,
    cancellation_check: &mut tokio::time::Interval,
    last_activity: Instant,
) -> io::Result<Option<Frame>> {
    loop {
        tokio::select! {
            frame = connection.read_next() => return frame,
            _ = cancellation_check.tick() => {
                if session.as_ref().is_some_and(|lease| !lease.is_active()) { return Ok(None); }
                if let Some(pointer) = session.as_mut().and_then(|lease| lease.poll_ui()) {
                    connection.write_json(&serde_json::json!({"t":"ui_pointer","action":pointer.action,"x":pointer.x,"y":pointer.y,"wheel":pointer.wheel})).await?;
                }
                let idle_limit = if session.is_some() { Duration::from_secs(6) } else { Duration::from_secs(150) };
                if last_activity.elapsed() >= idle_limit { return Ok(None); }
            }
        }
    }
}

async fn handle_command(
    connection: &mut ControlConnection,
    lease: Option<&mut Box<dyn SessionLease>>,
    payload: &[u8],
    mid: u64,
) -> io::Result<bool> {
    let message: serde_json::Value = serde_json::from_slice(payload).map_err(to_io_error)?;
    match message.get("name").and_then(serde_json::Value::as_str) {
        Some("bye") => return Ok(true),
        Some("keyframe" | "reset") => {
            if lease.is_none_or(|lease| lease.keyframe().is_err()) {
                connection.write_error(mid, "E_NOT_READY").await?;
            }
        }
        _ => connection.write_error(mid, "E_COMMAND").await?,
    }
    Ok(false)
}

async fn handle_input(
    connection: &mut ControlConnection,
    lease: Option<Box<dyn SessionLease>>,
    payload: &[u8],
    mid: u64,
) -> io::Result<Option<Box<dyn SessionLease>>> {
    let Some(mut lease) = lease else {
        return Ok(None);
    };
    let batch = serde_json::from_slice::<InputBatch>(payload)
        .ok()
        .filter(|input| input.ev.len() <= 128);
    let Some(batch) = batch else {
        connection.write_error(mid, "E_INPUT").await?;
        return Ok(Some(lease));
    };
    let (lease, result) = tokio::task::spawn_blocking(move || {
        let result = lease.input(&batch.ev);
        (lease, result)
    })
    .await
    .map_err(to_io_error)?;
    if result.is_err() {
        connection.write_error(mid, "E_INPUT").await?;
    }
    Ok(Some(lease))
}

async fn handle_video_request(
    connection: &mut ControlConnection,
    lease: Option<Box<dyn SessionLease>>,
    payload: &[u8],
    mid: u64,
) -> io::Result<Option<Box<dyn SessionLease>>> {
    let Some(mut lease) = lease else {
        return Ok(None);
    };
    let Ok(request) = serde_json::from_slice::<VideoRequest>(payload) else {
        connection.write_error(mid, "E_MODE").await?;
        return Ok(Some(lease));
    };
    let (lease, result) = tokio::task::spawn_blocking(move || {
        let result = match request {
            VideoRequest::Mode { w, h, refresh } => lease.change_mode(w,h,refresh).map(|mode|
                serde_json::json!({"t":"mode_changed","mid":1,"re":mid,"w":mode.w,"h":mode.h,"refresh":mode.refresh})),
            VideoRequest::Quality { max_bitrate_kbps, max_fps, codec, automatic } => {
                if codec == "h264" { lease.quality_mode(max_bitrate_kbps,max_fps,automatic).map(|video| {
                    let mode = lease.info().mode;
                    serde_json::json!({"t":"video_params","mid":1,"re":mid,"codec":video.codec,"profile":video.profile,"w":mode.w,"h":mode.h,"fps":video.fps,"bitrate_kbps":video.bitrate_kbps})
                }) } else { Err("only h264 is supported".into()) }
            }
        };
        (lease, result)
    })
    .await
    .map_err(to_io_error)?;
    match result {
        Ok(reply) => connection.write_json(&reply).await?,
        Err(error) => {
            andromon_log::event!("andromon: video reconfiguration rejected: {error}");
            connection.write_error(mid, "E_MODE").await?;
        }
    }
    Ok(Some(lease))
}

async fn accept_hello(connection: &mut ControlConnection, host: &HostInfo) -> io::Result<bool> {
    let frame = timeout(Duration::from_secs(5), connection.read_next())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "hello timed out"))??;
    let Some(frame) = frame else {
        return Ok(false);
    };
    if frame.message_type != TYPE_CONTROL_JSON {
        connection.write_error(0, "E_FRAME").await?;
        return Ok(false);
    }
    let hello = match serde_json::from_slice::<Hello>(&frame.payload) {
        Ok(hello) if hello.message_type == "hello" => hello,
        _ => {
            connection.write_error(0, "E_FRAME").await?;
            return Ok(false);
        }
    };
    if hello.protocol != PROTOCOL_VERSION {
        connection.write_error(hello.message_id, "E_PROTO").await?;
        return Ok(false);
    }
    connection
        .write_json(&HelloAck::from_hello(
            host,
            hello.message_id,
            host.is_paired(hello.client_id.as_deref()),
        ))
        .await?;
    Ok(true)
}

/// Binds a control listener on the requested address.
///
/// # Errors
///
/// Returns an I/O error when the address cannot be bound.
pub async fn bind(address: SocketAddr) -> io::Result<TcpListener> {
    TcpListener::bind(address).await
}

#[derive(Debug, Deserialize)]
struct Hello {
    #[serde(rename = "t")]
    message_type: String,
    #[serde(rename = "mid")]
    message_id: u64,
    #[serde(rename = "proto")]
    protocol: u32,
    #[serde(default)]
    client_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MessageType {
    #[serde(rename = "t")]
    message_type: String,
    #[serde(rename = "mid")]
    message_id: u64,
}

#[derive(Debug, Serialize)]
struct HelloAck<'a> {
    #[serde(rename = "t")]
    message_type: &'static str,
    #[serde(rename = "mid")]
    message_id: u64,
    #[serde(rename = "re")]
    reply_to: u64,
    proto: u32,
    host_id: &'a str,
    name: &'a str,
    app: &'static str,
    vdisplay: bool,
    paired: bool,
    max_sessions: u8,
    codecs: Vec<&'static str>,
    features: Vec<&'static str>,
}

impl<'a> HelloAck<'a> {
    fn from_hello(host: &'a HostInfo, reply_to: u64, paired: bool) -> Self {
        Self {
            message_type: "hello_ack",
            message_id: 1,
            reply_to,
            proto: PROTOCOL_VERSION,
            host_id: &host.host_id,
            name: &host.host_name,
            app: concat!("andromon ", env!("CARGO_PKG_VERSION")),
            vdisplay: host.virtual_display_available,
            paired,
            max_sessions: host.max_sessions,
            features: if host.session_factory.is_some() {
                vec!["remote_ui", "adaptive_quality"]
            } else {
                Vec::new()
            },
            codecs: if host.session_factory.is_some() {
                vec!["h264"]
            } else {
                Vec::new()
            },
        }
    }
}

#[derive(Debug, Deserialize)]
struct PairRequest {
    #[serde(rename = "mid")]
    message_id: u64,
    #[serde(rename = "name")]
    device_name: String,
    #[serde(rename = "device_id")]
    client_id: String,
}

#[derive(Debug, Deserialize)]
struct PairConfirm {
    #[serde(rename = "mid")]
    message_id: u64,
    code: String,
}

#[derive(Debug, Deserialize)]
struct AuthRequest {
    #[serde(rename = "mid")]
    message_id: u64,
    client_id: String,
    token: String,
}

#[derive(Deserialize)]
struct InputBatch {
    ev: Vec<InputEvent>,
}

#[derive(Deserialize)]
#[serde(tag = "t")]
enum VideoRequest {
    #[serde(rename = "mode_request")]
    Mode { w: u32, h: u32, refresh: u32 },
    #[serde(rename = "quality")]
    Quality {
        max_bitrate_kbps: u32,
        max_fps: u32,
        codec: String,
        #[serde(default)]
        automatic: bool,
    },
}

/// Decoder and transport counters from an authenticated client.
#[derive(Clone, Debug, Deserialize)]
pub struct ClientStats {
    pub fps: f64,
    pub decoded: u64,
    pub dropped: u64,
    pub queue_ms: f64,
    pub rtt_ms: f64,
    pub jitter_ms: f64,
}

/// Normalized button bounds in the image; modal UI captures this monitor's pointer input.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct UiLayout {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub modal: bool,
}
impl UiLayout {
    fn valid(&self) -> bool {
        [self.left, self.top, self.right, self.bottom]
            .iter()
            .all(|v| (0.0..=1.0).contains(v))
            && self.left < self.right
            && self.top < self.bottom
    }
}
/// Mouse input redirected to the client's own UI, never to Android system windows.
pub struct UiPointer {
    pub action: &'static str,
    pub x: f64,
    pub y: f64,
    pub wheel: f64,
}

impl ClientStats {
    fn valid(&self) -> bool {
        (0.0..=240.0).contains(&self.fps)
            && [self.queue_ms, self.rtt_ms, self.jitter_ms]
                .iter()
                .all(|v| (0.0..=60000.0).contains(v))
    }
}

#[derive(Debug, Serialize)]
struct PairChallenge {
    #[serde(rename = "t")]
    message_type: &'static str,
    #[serde(rename = "mid")]
    message_id: u64,
    #[serde(rename = "re")]
    reply_to: u64,
    digits: u8,
    ttl_s: u64,
}

#[derive(Debug, Serialize)]
struct PairOk<'a> {
    #[serde(rename = "t")]
    message_type: &'static str,
    #[serde(rename = "mid")]
    message_id: u64,
    #[serde(rename = "re")]
    reply_to: u64,
    token: &'a str,
    host_name: &'a str,
}

async fn handle_pair_request(
    connection: &mut ControlConnection,
    host: &HostInfo,
    payload: &[u8],
    pairing_binding: &mut Option<u64>,
) -> io::Result<()> {
    let Ok(request) = serde_json::from_slice::<PairRequest>(payload) else {
        return connection.write_error(0, "E_FRAME").await;
    };
    let (Some(trust), Some(presenter)) = (&host.trust, &host.pairing_presenter) else {
        return connection
            .write_error(request.message_id, "E_PAIR_UI")
            .await;
    };
    let challenge = {
        let Ok(mut store) = trust.lock() else {
            return connection.write_error(request.message_id, "E_STORE").await;
        };
        store.start_pairing(
            request.client_id.clone(),
            request.device_name.clone(),
            SystemTime::now(),
        )
    };
    match challenge {
        Ok(challenge) => {
            *pairing_binding = Some(challenge.binding);
            presenter.present(&PairingPresentation {
                device_name: request.device_name,
                client_id: request.client_id,
                code: challenge.code,
                ttl_seconds: challenge.ttl.as_secs(),
                binding: challenge.binding,
            });
            connection
                .write_json(&PairChallenge {
                    message_type: "pair_challenge",
                    message_id: 1,
                    reply_to: request.message_id,
                    digits: 6,
                    ttl_s: challenge.ttl.as_secs(),
                })
                .await
        }
        Err(PairingError::Locked(_)) => {
            connection
                .write_error(request.message_id, "E_PAIR_LOCKED")
                .await
        }
        Err(_) => {
            connection
                .write_error(request.message_id, "E_PAIR_REQUEST")
                .await
        }
    }
}

async fn handle_pair_confirm(
    connection: &mut ControlConnection,
    host: &HostInfo,
    payload: &[u8],
    binding: u64,
) -> io::Result<()> {
    let Ok(request) = serde_json::from_slice::<PairConfirm>(payload) else {
        return connection.write_error(0, "E_FRAME").await;
    };
    let Some(trust) = &host.trust else {
        return connection
            .write_error(request.message_id, "E_PAIR_UI")
            .await;
    };
    let result = {
        let Ok(mut store) = trust.lock() else {
            return connection.write_error(request.message_id, "E_STORE").await;
        };
        store.confirm_pairing(&request.code, binding, SystemTime::now())
    };
    match result {
        Ok(grant) => {
            if let Some(presenter) = &host.pairing_presenter {
                presenter.clear(binding);
            }
            connection
                .write_json(&PairOk {
                    message_type: "pair_ok",
                    message_id: 1,
                    reply_to: request.message_id,
                    token: &grant.token,
                    host_name: &host.host_name,
                })
                .await
        }
        Err(PairingError::IncorrectCode) => {
            connection
                .write_error(request.message_id, "E_PAIR_CODE")
                .await
        }
        Err(PairingError::Expired) => {
            if let Some(presenter) = &host.pairing_presenter {
                presenter.clear(binding);
            }
            connection
                .write_error(request.message_id, "E_PAIR_TTL")
                .await
        }
        Err(PairingError::Locked(_)) => {
            connection
                .write_error(request.message_id, "E_PAIR_LOCKED")
                .await
        }
        Err(PairingError::Store(_)) => connection.write_error(request.message_id, "E_STORE").await,
        Err(_) => {
            connection
                .write_error(request.message_id, "E_PAIR_REQUEST")
                .await
        }
    }
}

async fn handle_auth(
    connection: &mut ControlConnection,
    host: &HostInfo,
    payload: &[u8],
) -> io::Result<Option<Box<dyn SessionLease>>> {
    let Ok(request) = serde_json::from_slice::<AuthRequest>(payload) else {
        connection.write_error(0, "E_FRAME").await?;
        return Ok(None);
    };
    let Some(trust) = &host.trust else {
        connection.write_error(request.message_id, "E_AUTH").await?;
        return Ok(None);
    };
    let result = {
        let Ok(mut store) = trust.lock() else {
            connection
                .write_error(request.message_id, "E_STORE")
                .await?;
            return Ok(None);
        };
        store.authenticate(&request.client_id, &request.token, SystemTime::now())
    };
    match result {
        AuthResult::Accepted => {
            let Some(factory) = host.session_factory.clone() else {
                connection
                    .write_error(request.message_id, "E_NOT_READY")
                    .await?;
                return Ok(None);
            };
            let client_id = request.client_id;
            let result = tokio::task::spawn_blocking(move || factory.start(&client_id)).await;
            let lease = match result {
                Ok(Ok(lease)) => lease,
                error => {
                    let code = if matches!(&error, Ok(Err(SessionStartError::Busy))) {
                        "E_BUSY"
                    } else {
                        "E_NOT_READY"
                    };
                    match error {
                        Ok(Err(message)) => {
                            andromon_log::event!("andromon: session start failed: {message}");
                        }
                        Err(error) => {
                            andromon_log::event!("andromon: session start task failed: {error}");
                        }
                        Ok(Ok(_)) => unreachable!(),
                    }
                    connection.write_error(request.message_id, code).await?;
                    return Ok(None);
                }
            };
            connection
                .write_json(&ReadyReply {
                    message_type: "ready",
                    message_id: 1,
                    reply_to: request.message_id,
                    info: lease.info(),
                })
                .await?;
            Ok(Some(lease))
        }
        AuthResult::Denied => {
            connection.write_error(request.message_id, "E_AUTH").await?;
            Ok(None)
        }
        AuthResult::Locked(_) => {
            connection
                .write_error(request.message_id, "E_AUTH_LOCKED")
                .await?;
            Ok(None)
        }
    }
}

#[derive(Serialize)]
struct ReadyReply {
    #[serde(rename = "t")]
    message_type: &'static str,
    #[serde(rename = "mid")]
    message_id: u64,
    #[serde(rename = "re")]
    reply_to: u64,
    #[serde(flatten)]
    info: SessionInfo,
}

#[derive(Debug, Serialize)]
struct ErrorReply {
    #[serde(rename = "t")]
    message_type: &'static str,
    #[serde(rename = "mid")]
    message_id: u64,
    #[serde(rename = "re")]
    reply_to: u64,
    err: &'static str,
}

/// A control socket paired with the shared incremental protocol decoder.
struct ControlConnection {
    stream: Box<dyn ConnectionStream>,
    decoder: FrameDecoder,
    pending: VecDeque<Frame>,
    next_message: u64,
}

impl ControlConnection {
    fn new(stream: impl ConnectionStream + 'static) -> Self {
        Self {
            stream: Box::new(stream),
            decoder: FrameDecoder::new(Channel::Control),
            pending: VecDeque::new(),
            next_message: 1,
        }
    }

    async fn read_next(&mut self) -> io::Result<Option<Frame>> {
        if let Some(frame) = self.pending.pop_front() {
            return Ok(Some(frame));
        }

        let mut buffer = [0_u8; READ_BUFFER_SIZE];
        loop {
            let received = self.stream.read(&mut buffer).await?;
            if received == 0 {
                return Ok(None);
            }

            let frames = self
                .decoder
                .push(&buffer[..received])
                .map_err(to_io_error)?;
            self.pending.extend(frames);
            if let Some(frame) = self.pending.pop_front() {
                return Ok(Some(frame));
            }
        }
    }

    async fn write_error(&mut self, reply_to: u64, error: &'static str) -> io::Result<()> {
        self.write_json(&ErrorReply {
            message_type: "error",
            message_id: 1,
            reply_to,
            err: error,
        })
        .await
    }

    async fn write_json<T: Serialize>(&mut self, value: &T) -> io::Result<()> {
        let mut value = serde_json::to_value(value).map_err(to_io_error)?;
        let object = value
            .as_object_mut()
            .ok_or_else(|| io::Error::other("control reply must be an object"))?;
        object.insert("mid".into(), self.next_message.into());
        self.next_message = self
            .next_message
            .checked_add(1)
            .ok_or_else(|| io::Error::other("control sequence exhausted"))?;
        let payload = serde_json::to_vec(&value).map_err(to_io_error)?;
        let frame =
            Frame::new(Channel::Control, TYPE_CONTROL_JSON, payload).map_err(to_io_error)?;
        let bytes = frame.encode(Channel::Control).map_err(to_io_error)?;
        timeout(Duration::from_secs(5), self.stream.write_all(&bytes))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "control write timed out"))?
    }
}

fn to_io_error(error: impl std::error::Error + Send + Sync + 'static) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::PathBuf,
        process,
        sync::atomic::{AtomicBool, Ordering},
    };

    use andromon_trust::TrustStore;
    use serde_json::{Value, json};
    use tokio::net::TcpStream;

    fn host_info() -> HostInfo {
        HostInfo::new("0f1e2d3c".to_owned(), "TEST-HOST".to_owned(), false)
    }

    #[derive(Default)]
    struct CapturingPresenter(Mutex<Option<PairingPresentation>>);

    struct TestFactory(Arc<AtomicBool>, Option<Arc<AtomicBool>>);
    struct TestLease(Arc<AtomicBool>, Option<Arc<AtomicBool>>);

    impl SessionFactory for TestFactory {
        fn start(&self, _: &str) -> Result<Box<dyn SessionLease>, SessionStartError> {
            Ok(Box::new(TestLease(Arc::clone(&self.0), self.1.clone())))
        }
    }

    impl SessionLease for TestLease {
        fn is_active(&self) -> bool {
            !self
                .1
                .as_ref()
                .is_some_and(|cancelled| cancelled.load(Ordering::Acquire))
        }
        fn info(&self) -> SessionInfo {
            SessionInfo {
                session_id: "ab".repeat(32),
                mport: 44778,
                mode: SessionMode {
                    w: 1920,
                    h: 1080,
                    refresh: 60,
                    virtual_display: true,
                },
                video: SessionVideo {
                    codec: "h264".into(),
                    profile: "baseline".into(),
                    fps: 30,
                    bitrate_kbps: 12000,
                },
            }
        }
        fn start_media(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn input(&mut self, _: &[InputEvent]) -> Result<(), String> {
            Ok(())
        }
    }

    impl Drop for TestLease {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl PairingPresenter for CapturingPresenter {
        fn present(&self, request: &PairingPresentation) {
            *self.0.lock().expect("presentation lock") = Some(request.clone());
        }
    }

    fn test_data_dir(name: &str) -> PathBuf {
        PathBuf::from("target").join(format!("andromon-net-{name}-{}", process::id()))
    }

    async fn send_json(stream: &mut (impl AsyncWrite + Unpin), value: Value) {
        let payload = serde_json::to_vec(&value).expect("serializes test JSON");
        let frame = Frame::new(Channel::Control, TYPE_CONTROL_JSON, payload).expect("valid frame");
        stream
            .write_all(&frame.encode(Channel::Control).expect("encodes frame"))
            .await
            .expect("sends frame");
    }

    async fn read_json(stream: &mut (impl AsyncRead + Unpin)) -> Value {
        let mut decoder = FrameDecoder::new(Channel::Control);
        let mut buffer = [0_u8; READ_BUFFER_SIZE];
        loop {
            let received = stream.read(&mut buffer).await.expect("reads reply");
            assert_ne!(received, 0, "server closed before replying");
            let frames = decoder
                .push(&buffer[..received])
                .expect("valid reply frame");
            if let Some(frame) = frames.first() {
                return serde_json::from_slice(&frame.payload).expect("reply JSON");
            }
        }
    }

    #[tokio::test]
    async fn hello_receives_the_documented_acknowledgement() {
        let listener = bind("127.0.0.1:0".parse().expect("socket address"))
            .await
            .expect("binds listener");
        let address = listener.local_addr().expect("listener address");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accepts");
            handle_connection(stream, host_info()).await
        });

        let mut client = TcpStream::connect(address).await.expect("connects client");
        send_json(&mut client, json!({"t":"hello","mid":7,"proto":1})).await;

        assert_eq!(
            read_json(&mut client).await,
            json!({
                "t":"hello_ack", "mid":1, "re":7, "proto":1,
                "host_id":"0f1e2d3c", "name":"TEST-HOST", "app":concat!("andromon ", env!("CARGO_PKG_VERSION")),
                "vdisplay":false, "paired":false, "max_sessions":4, "codecs":[], "features":[]
            })
        );
        drop(client);
        server
            .await
            .expect("server task does not panic")
            .expect("server exits cleanly");
    }

    #[tokio::test]
    async fn incompatible_protocol_receives_error() {
        let listener = bind("127.0.0.1:0".parse().expect("socket address"))
            .await
            .expect("binds listener");
        let address = listener.local_addr().expect("listener address");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accepts");
            handle_connection(stream, host_info()).await
        });

        let mut client = TcpStream::connect(address).await.expect("connects client");
        send_json(&mut client, json!({"t":"hello","mid":7,"proto":99})).await;

        assert_eq!(
            read_json(&mut client).await,
            json!({"t":"error", "mid":1, "re":7, "err":"E_PROTO"})
        );
        drop(client);
        server
            .await
            .expect("server task does not panic")
            .expect("server exits cleanly");
    }

    #[tokio::test]
    async fn control_hello_works_over_tls() {
        use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
        use tokio_rustls::TlsConnector;

        let data_dir = test_data_dir("tls");
        let identity = andromon_trust::HostIdentity::load_or_create(&data_dir).unwrap();
        let tls = HostTls::from_identity(&identity, "127.0.0.1".parse().unwrap()).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(tls.certificate().clone()).unwrap();
        let client_config = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(client_config));
        let listener = bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let address = listener.local_addr().unwrap();
        let acceptor = tls.acceptor();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let stream = acceptor.accept(socket).await.unwrap();
            handle_connection(stream, host_info()).await
        });
        let socket = TcpStream::connect(address).await.unwrap();
        let mut client = connector
            .connect(
                ServerName::try_from("localhost").unwrap().to_owned(),
                socket,
            )
            .await
            .unwrap();
        send_json(&mut client, json!({"t":"hello","mid":7,"proto":1})).await;
        assert_eq!(read_json(&mut client).await["t"], "hello_ack");
        client.shutdown().await.unwrap();
        server.await.unwrap().unwrap();
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn authenticated_session_is_released_when_control_disconnects() {
        let data_dir = test_data_dir("session-lifetime");
        let mut trust = TrustStore::load_or_create(&data_dir).unwrap();
        let now = SystemTime::now();
        let challenge = trust
            .start_pairing("a1b2c3d4e5f60718".into(), "test".into(), now)
            .unwrap();
        let grant = trust
            .confirm_pairing(&challenge.code, challenge.binding, now)
            .unwrap();
        let released = Arc::new(AtomicBool::new(false));
        let host = host_info()
            .with_trust_store(Arc::new(Mutex::new(trust)))
            .with_session_factory(Arc::new(TestFactory(Arc::clone(&released), None)));
        let listener = bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            handle_connection(stream, host).await
        });
        let mut client = TcpStream::connect(address).await.unwrap();
        send_json(&mut client, json!({"t":"hello","mid":1,"proto":1})).await;
        read_json(&mut client).await;
        send_json(
            &mut client,
            json!({"t":"auth","mid":2,"client_id":grant.client_id,"token":grant.token}),
        )
        .await;
        assert_eq!(read_json(&mut client).await["t"], "ready");
        send_json(&mut client, json!({"t":"start_media","mid":3})).await;
        assert_eq!(read_json(&mut client).await["t"], "media_ready");
        assert!(!released.load(Ordering::SeqCst));
        drop(client);
        server.await.unwrap().unwrap();
        assert!(released.load(Ordering::SeqCst));
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn local_cancellation_closes_an_idle_authenticated_connection() {
        let data_dir = test_data_dir("local-cancellation");
        let now = SystemTime::now();
        let mut trust = TrustStore::load_or_create(&data_dir).unwrap();
        let challenge = trust
            .start_pairing("a1b2c3d4e5f60718".into(), "test".into(), now)
            .unwrap();
        let grant = trust
            .confirm_pairing(&challenge.code, challenge.binding, now)
            .unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let released = Arc::new(AtomicBool::new(false));
        let host = host_info()
            .with_trust_store(Arc::new(Mutex::new(trust)))
            .with_session_factory(Arc::new(TestFactory(
                Arc::clone(&released),
                Some(Arc::clone(&cancelled)),
            )));
        let listener = bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            handle_connection(stream, host).await
        });
        let mut client = TcpStream::connect(address).await.unwrap();
        send_json(&mut client, json!({"t":"hello","mid":1,"proto":1})).await;
        read_json(&mut client).await;
        send_json(
            &mut client,
            json!({"t":"auth","mid":2,"client_id":grant.client_id,"token":grant.token}),
        )
        .await;
        assert_eq!(read_json(&mut client).await["t"], "ready");
        cancelled.store(true, Ordering::Release);
        let mut byte = [0];
        assert_eq!(
            timeout(Duration::from_secs(2), client.read(&mut byte))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        server.await.unwrap().unwrap();
        assert!(released.load(Ordering::Acquire));
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn pairing_returns_a_token_only_after_local_code_confirmation() {
        let data_dir = test_data_dir("pairing");
        let trust = Arc::new(Mutex::new(
            TrustStore::load_or_create(&data_dir).expect("opens trust store"),
        ));
        let presenter = Arc::new(CapturingPresenter::default());
        let host = host_info()
            .with_trust_store(Arc::clone(&trust))
            .with_pairing_presenter(Arc::clone(&presenter) as Arc<dyn PairingPresenter>);
        let listener = bind("127.0.0.1:0".parse().expect("socket address"))
            .await
            .expect("binds listener");
        let address = listener.local_addr().expect("listener address");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accepts");
            handle_connection(stream, host).await
        });

        let mut client = TcpStream::connect(address).await.expect("connects client");
        send_json(
            &mut client,
            json!({"t":"hello","mid":1,"proto":1,"client_id":"a1b2c3d4e5f60718"}),
        )
        .await;
        assert_eq!(read_json(&mut client).await["paired"], false);
        send_json(
            &mut client,
            json!({"t":"pair_request","mid":2,"name":"Test tablet","device_id":"a1b2c3d4e5f60718"}),
        )
        .await;
        assert_eq!(
            read_json(&mut client).await,
            json!({"t":"pair_challenge","mid":2,"re":2,"digits":6,"ttl_s":120})
        );
        let code = presenter
            .0
            .lock()
            .expect("presentation lock")
            .as_ref()
            .expect("host displayed pairing code")
            .code
            .clone();
        send_json(&mut client, json!({"t":"pair_confirm","mid":3,"code":code})).await;
        let paired = read_json(&mut client).await;
        let token = paired["token"].as_str().expect("token string").to_owned();
        assert_eq!(paired["t"], "pair_ok");
        assert_eq!(token.len(), 64);
        assert!(
            !fs::read_to_string(data_dir.join("trust.json"))
                .expect("reads trust store")
                .contains(&token)
        );

        send_json(
            &mut client,
            json!({"t":"auth","mid":4,"client_id":"a1b2c3d4e5f60718","token":token}),
        )
        .await;
        assert_eq!(
            read_json(&mut client).await,
            json!({"t":"error","mid":4,"re":4,"err":"E_NOT_READY"})
        );
        drop(client);
        server
            .await
            .expect("server task does not panic")
            .expect("server exits cleanly");
        fs::remove_dir_all(data_dir).expect("removes test data");
    }
}
