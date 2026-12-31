//! Owns the virtual-monitor session and its TLS media connection.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError},
    },
    time::{Duration, Instant},
};

use crate::worker::SessionWorker;
use andromon_net::{
    InputEvent, SessionFactory, SessionInfo, SessionLease, SessionMode, SessionStartError,
    SessionVideo,
    media::{PendingMediaConnection, VideoMetadata},
};
use andromon_proto::{Frame, TYPE_IDLE_MARK, video::VideoFrame};
use andromon_security::HostTls;
use andromon_stream::VideoStream;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rand_core::{OsRng, RngCore};
use tokio::{net::TcpListener, time::timeout};

const FPS: u32 = 30;
const BITRATE_KBPS: u32 = 12_000;

/// Allocates independent capture/media leases from the prepared VDD target pool.
pub struct HostRuntime {
    registry: Arc<Mutex<Registry>>,
    media_port: u16,
    targets: Vec<String>,
    hotplug: Option<Arc<andromon_display::HotplugDriver>>,
    limit: u8,
    media_alive: AtomicBool,
    _apartment: crate::apartment::MtaLifetime,
}

#[derive(Default)]
struct Registry {
    slots: BTreeMap<String, Slot>,
}

struct Slot {
    #[cfg(test)]
    decoded: u64,
    target: String,
    client_id: String,
    info: SessionInfo,
    stream: Option<VideoStream>,
    first_frame: Option<VideoFrame>,
    metadata: VideoMetadata,
    cancelled: Arc<AtomicBool>,
    armed: bool,
    media_running: bool,
    control_alive: bool,
    display: Arc<Mutex<SessionWorker>>,
    commands: Option<SyncSender<MediaCommand>>,
    keyframe_requested: Arc<AtomicBool>,
    fallback_requested: Arc<AtomicBool>,
}

struct MediaResources {
    session_id: String,
    stream: VideoStream,
    first: VideoFrame,
    metadata: VideoMetadata,
    cancelled: Arc<AtomicBool>,
    display: Arc<Mutex<SessionWorker>>,
    commands: Receiver<MediaCommand>,
    keyframe_requested: Arc<AtomicBool>,
    fallback_requested: Arc<AtomicBool>,
}

enum MediaCommand {
    Feedback(andromon_net::ClientStats),
    Reconfigure(ModeChange),
}

struct ModeChange {
    width: u32,
    height: u32,
    refresh: u32,
    fps: u32,
    bitrate_kbps: u32,
    apply_display: bool,
    automatic: Option<bool>,
    reply: Option<SyncSender<Result<SessionInfo, String>>>,
}

struct Lease {
    registry: Arc<Mutex<Registry>>,
    info: SessionInfo,
    cancelled: Arc<AtomicBool>,
    worker: Option<Arc<Mutex<SessionWorker>>>,
}

struct MediaGuard {
    registry: Arc<Mutex<Registry>>,
    session_id: String,
    display: Option<Arc<Mutex<SessionWorker>>>,
}

impl Drop for MediaGuard {
    fn drop(&mut self) {
        if let Ok(mut registry) = self.registry.lock() {
            if let Some(slot) = registry.slots.get_mut(&self.session_id) {
                slot.media_running = false;
                slot.cancelled.store(true, Ordering::Release);
                if !slot.control_alive {
                    drop(registry.slots.remove(&self.session_id));
                }
            }
            // A new session must not start until this display is detached.
            drop(self.display.take());
        }
    }
}

impl HostRuntime {
    #[cfg(test)]
    pub fn new(media_port: u16) -> Result<Self, String> {
        Self::with_limit(media_port, 4)
    }

    pub fn with_limit(media_port: u16, limit: u8) -> Result<Self, String> {
        let hotplug = andromon_display::HotplugDriver::connect().ok();
        let mut targets: Vec<_> = andromon_display::display_paths()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|p| {
                p.available
                    && p.target_device_path
                        .to_ascii_uppercase()
                        .contains("DISPLAY#MTT1337#")
            })
            .map(|p| p.target_device_path)
            .collect();
        targets.sort();
        targets.dedup();
        targets.truncate(usize::from(limit.min(4)));
        Ok(Self {
            registry: Arc::new(Mutex::new(Registry::default())),
            media_port,
            targets,
            hotplug,
            limit: limit.min(4),
            media_alive: AtomicBool::new(true),
            _apartment: crate::apartment::MtaLifetime::new()?,
        })
    }
    pub fn capacity(&self) -> u8 {
        if self.hotplug.is_some() {
            return self.limit;
        }
        u8::try_from(self.targets.len()).unwrap_or(0)
    }

    /// Holds the same lock as start/drop through the complete topology update.
    /// A target being opened must never be mistaken for an unused reserved target.
    pub fn reconcile_displays(&self) -> Result<usize, String> {
        if self.hotplug.is_some() {
            return Ok(0);
        }
        let registry = match self.registry.try_lock() {
            Ok(registry) => registry,
            Err(std::sync::TryLockError::WouldBlock) => return Ok(0),
            Err(error) => return Err(error.to_string()),
        };
        let leased: Vec<_> = registry
            .slots
            .values()
            .map(|slot| slot.target.clone())
            .collect();
        andromon_display::reconcile_vdd_targets(&leased).map_err(|error| error.to_string())
    }

    pub fn disconnect(&self, client_id: &str) -> Result<(), String> {
        let registry = self.registry.lock().map_err(|e| e.to_string())?;
        for slot in registry
            .slots
            .values()
            .filter(|slot| slot.client_id == client_id)
        {
            slot.cancelled.store(true, Ordering::Release);
        }
        Ok(())
    }
    pub fn session_status(&self) -> Vec<(String, SessionMode, Option<String>)> {
        let Ok(registry) = self.registry.try_lock() else {
            return Vec::new();
        };
        registry
            .slots
            .values()
            .map(|slot| {
                (
                    slot.client_id.clone(),
                    slot.info.mode.clone(),
                    slot.media_running.then(|| slot.metadata.encoder.clone()),
                )
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn decoded_frames(&self, client_id: &str) -> Option<u64> {
        self.registry
            .lock()
            .ok()?
            .slots
            .values()
            .find(|slot| slot.client_id == client_id)
            .map(|slot| slot.decoded)
    }

    pub fn self_test(&self) -> Result<SessionMode, String> {
        let before = andromon_display::enumerate_monitors().map_err(|error| error.to_string())?;
        let session = self
            .start("local-diagnostic")
            .map_err(|error| error.to_string())?;
        let mode = session.info().mode;
        drop(session);
        for _ in 0..100 {
            if andromon_display::enumerate_monitors().map_err(|error| error.to_string())? == before
            {
                return Ok(mode);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err("original display layout was not restored".into())
    }

    /// Runs the TLS media listener until the process exits.
    pub async fn serve_media(&self, listener: TcpListener, tls: &HostTls) -> io::Result<()> {
        let acceptor = tls.acceptor();
        loop {
            let (socket, peer) = match listener.accept().await {
                Ok(connection) => connection,
                Err(error) => {
                    self.media_alive.store(false, Ordering::Release);
                    return Err(error);
                }
            };
            let local = socket.local_addr()?;
            let acceptor = acceptor.clone();
            let registry = Arc::clone(&self.registry);
            tokio::spawn(async move {
                let Ok(Ok(stream)) = timeout(Duration::from_secs(5), acceptor.accept(socket)).await
                else {
                    return;
                };
                let Ok(pending) = PendingMediaConnection::read(stream).await else {
                    return;
                };
                let id = pending.session_id().to_owned();
                let Ok(mut media) = pending.authorize(&id) else {
                    return;
                };
                let Some(resources) = take_media(&registry, &id) else {
                    return;
                };
                let guard = MediaGuard {
                    registry: Arc::clone(&registry),
                    session_id: id,
                    display: Some(Arc::clone(&resources.display)),
                };
                if media
                    .negotiate_udp(local, peer, Arc::clone(&resources.fallback_requested))
                    .await
                    .is_err()
                {
                    drop(resources);
                    return;
                }
                let handle = tokio::runtime::Handle::current();
                tokio::task::spawn_blocking(move || {
                    let _guard = guard;
                    run_media(resources, media, &registry, &handle);
                });
            });
        }
    }
}

#[allow(clippy::too_many_lines)]
fn run_media(
    resources: MediaResources,
    mut media: andromon_net::media::MediaConnection,
    registry: &Mutex<Registry>,
    handle: &tokio::runtime::Handle,
) {
    let MediaResources {
        session_id,
        mut stream,
        first,
        metadata,
        cancelled,
        display,
        commands,
        keyframe_requested,
        fallback_requested: _,
    } = resources;
    let result = handle.block_on(async {
        media.send_metadata(&metadata).await?;
        media
            .send(&first.to_frame().map_err(io::Error::other)?)
            .await
    });
    if result.is_ok() {
        let mut last_packet = Instant::now();
        let mut last_probe = Instant::now();
        let mut last_source_seen = Instant::now();
        let mut capture_closed = false;
        let mut current_fps = metadata.fps;
        let mut current_bitrate = metadata.bitrate_kbps;
        let mut adaptive = crate::adaptive::AdaptiveQuality::new(Instant::now());
        let mut current_monitor = match display.lock() {
            Ok(worker) => worker.monitor.clone(),
            Err(_) => return,
        };
        while !cancelled.load(Ordering::Acquire) {
            if keyframe_requested.swap(false, Ordering::AcqRel) {
                stream.request_keyframe();
            }
            if last_probe.elapsed() >= Duration::from_millis(500) {
                last_probe = Instant::now();
                let refreshed = display
                    .lock()
                    .map_err(|error| error.to_string())
                    .and_then(|mut worker| worker.refresh_monitor());
                if let Ok(monitor) = refreshed {
                    last_source_seen = Instant::now();
                    if monitor != current_monitor || capture_closed || stream.is_finished() {
                        let change = ModeChange {
                            width: monitor.width,
                            height: monitor.height,
                            refresh: monitor.refresh_hz,
                            fps: current_fps,
                            bitrate_kbps: current_bitrate,
                            apply_display: false,
                            automatic: None,
                            reply: None,
                        };
                        match replace_stream(
                            stream,
                            &change,
                            &display,
                            registry,
                            handle,
                            &mut media,
                            &session_id,
                        ) {
                            Ok((next, _)) => {
                                stream = next;
                                andromon_log::event!(
                                    "andromon: capture source {} {}x{} mirrored={}",
                                    monitor.device_name,
                                    monitor.width,
                                    monitor.height,
                                    monitor.mirrored
                                );
                                current_monitor = monitor;
                                capture_closed = false;
                                last_packet = Instant::now();
                            }
                            Err(error) => {
                                andromon_log::event!(
                                    "andromon: could not refresh capture: {error}"
                                );
                                return;
                            }
                        }
                    }
                } else if last_source_seen.elapsed() >= Duration::from_secs(5) {
                    break;
                }
            }
            if let Ok(command) = commands.try_recv() {
                let command = match command {
                    MediaCommand::Feedback(stats) => {
                        let Some((bitrate_kbps, fps)) = adaptive.feedback(&stats, Instant::now())
                        else {
                            continue;
                        };
                        andromon_log::event!(
                            "andromon: adaptive quality {} kbps / {} fps (queue {:.0} ms, RTT {:.0} ms)",
                            bitrate_kbps,
                            fps,
                            stats.queue_ms,
                            stats.rtt_ms
                        );
                        ModeChange {
                            width: current_monitor.width,
                            height: current_monitor.height,
                            refresh: current_monitor.refresh_hz,
                            fps,
                            bitrate_kbps,
                            apply_display: false,
                            automatic: None,
                            reply: None,
                        }
                    }
                    MediaCommand::Reconfigure(command) => command,
                };
                let valid = if command.apply_display {
                    display
                        .lock()
                        .map_err(|error| error.to_string())
                        .and_then(|mut worker| {
                            worker.validate_mode(command.width, command.height, command.refresh)
                        })
                } else {
                    Ok(())
                };
                if let Err(error) = valid {
                    if let Some(reply) = command.reply {
                        let _ = reply.send(Err(error));
                    }
                    continue;
                }
                match replace_stream(
                    stream,
                    &command,
                    &display,
                    registry,
                    handle,
                    &mut media,
                    &session_id,
                ) {
                    Ok((next, mode)) => {
                        stream = next;
                        current_fps = mode.video.fps;
                        current_bitrate = mode.video.bitrate_kbps;
                        if let Some(automatic) = command.automatic {
                            adaptive.configure(
                                automatic,
                                current_bitrate,
                                current_fps,
                                Instant::now(),
                            );
                        }
                        if let Ok(worker) = display.lock() {
                            current_monitor = worker.monitor.clone();
                        }
                        if let Some(reply) = command.reply {
                            let _ = reply.send(Ok(mode));
                        }
                    }
                    Err(error) => {
                        andromon_log::event!("andromon: video reconfiguration failed: {error}");
                        if let Some(reply) = command.reply {
                            let _ = reply.send(Err(error));
                        }
                        let _ = handle.block_on(media.shutdown());
                        return;
                    }
                }
            }
            match stream.frames().recv_timeout(Duration::from_millis(200)) {
                Ok(frame) => {
                    let Ok(frame) = frame.to_frame() else {
                        break;
                    };
                    if let Err(error) = handle.block_on(media.send(&frame)) {
                        andromon_log::event!("andromon: media transmission stopped: {error}");
                        break;
                    }
                    last_packet = Instant::now();
                }
                Err(RecvTimeoutError::Timeout) => {
                    if last_packet.elapsed() >= Duration::from_secs(1) {
                        let idle = Frame {
                            message_type: TYPE_IDLE_MARK,
                            payload: Vec::new(),
                        };
                        if handle.block_on(media.send(&idle)).is_err() {
                            break;
                        }
                        last_packet = Instant::now();
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    capture_closed = true;
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
    let _ = handle.block_on(media.shutdown());
    let _ = stream.stop();
}

fn replace_stream(
    stream: VideoStream,
    command: &ModeChange,
    display: &Mutex<SessionWorker>,
    registry: &Mutex<Registry>,
    handle: &tokio::runtime::Handle,
    media: &mut andromon_net::media::MediaConnection,
    session_id: &str,
) -> Result<(VideoStream, SessionInfo), String> {
    let timeline = stream.timeline();
    if let Err(error) = stream.stop() {
        andromon_log::event!("andromon: previous capture ended: {error}");
    }
    let (monitor, target) = {
        let mut worker = display.lock().map_err(|error| error.to_string())?;
        let monitor = if command.apply_display {
            worker.set_mode(command.width, command.height, command.refresh)?
        } else {
            worker.monitor.clone()
        };
        (monitor, worker.target().to_owned())
    };
    let (next, first, metadata) =
        prepare_video(&monitor, command.fps, command.bitrate_kbps, Some(&timeline))?;
    handle
        .block_on(async {
            media.send_metadata(&metadata).await?;
            media
                .send(&first.to_frame().map_err(io::Error::other)?)
                .await
        })
        .map_err(|error| error.to_string())?;
    let mode = SessionMode {
        w: monitor.width,
        h: monitor.height,
        refresh: monitor.refresh_hz,
        virtual_display: true,
    };
    let mut registry = registry.lock().map_err(|error| error.to_string())?;
    let slot = registry
        .slots
        .get_mut(session_id)
        .ok_or("session expired")?;
    slot.info.mode = mode;
    slot.target = target;
    slot.info.video = SessionVideo {
        codec: "h264".into(),
        profile: metadata.profile.clone(),
        fps: metadata.fps,
        bitrate_kbps: metadata.bitrate_kbps,
    };
    slot.metadata = metadata;
    Ok((next, slot.info.clone()))
}

impl SessionFactory for HostRuntime {
    fn start(&self, client_id: &str) -> Result<Box<dyn SessionLease>, SessionStartError> {
        if !self.media_alive.load(Ordering::Acquire) {
            return Err("media listener is unavailable".into());
        }
        let mut registry = self.registry.lock().map_err(|error| error.to_string())?;
        if self.capacity() == 0 {
            return Err("virtual display pool is unavailable".into());
        }
        if registry
            .slots
            .values()
            .any(|slot| slot.client_id == client_id)
        {
            return Err(SessionStartError::Busy);
        }
        if registry.slots.len() >= usize::from(self.capacity()) {
            return Err(SessionStartError::Busy);
        }
        let worker = if let Some(driver) = &self.hotplug {
            SessionWorker::spawn_hotplug(driver, monitor_identity(client_id))
                .map_err(|error| error.to_string())?
        } else {
            let target = self
                .targets
                .iter()
                .find(|target| !registry.slots.values().any(|slot| &slot.target == *target))
                .ok_or(SessionStartError::Busy)?
                .clone();
            SessionWorker::spawn_for(&target).map_err(|error| error.to_string())?
        };
        let target = worker.target().to_owned();
        let monitor = worker.monitor.clone();
        let display = Arc::new(Mutex::new(worker));
        let (stream, first, metadata) = prepare_video(&monitor, FPS, BITRATE_KBPS, None)?;
        let secret = random_secret();
        let info = SessionInfo {
            session_id: secret,
            mport: self.media_port,
            mode: SessionMode {
                w: monitor.width,
                h: monitor.height,
                refresh: monitor.refresh_hz,
                virtual_display: true,
            },
            video: SessionVideo {
                codec: "h264".into(),
                profile: metadata.profile.clone(),
                fps: FPS,
                bitrate_kbps: BITRATE_KBPS,
            },
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        registry.slots.insert(
            info.session_id.clone(),
            Slot {
                #[cfg(test)]
                decoded: 0,
                target,
                client_id: client_id.to_owned(),
                info: info.clone(),
                stream: Some(stream),
                first_frame: Some(first),
                metadata,
                cancelled: Arc::clone(&cancelled),
                armed: false,
                media_running: false,
                control_alive: true,
                display: Arc::clone(&display),
                commands: None,
                keyframe_requested: Arc::new(AtomicBool::new(false)),
                fallback_requested: Arc::new(AtomicBool::new(false)),
            },
        );
        Ok(Box::new(Lease {
            registry: Arc::clone(&self.registry),
            info,
            cancelled,
            worker: Some(display),
        }))
    }
}

impl SessionLease for Lease {
    fn is_active(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire)
    }
    fn info(&self) -> SessionInfo {
        self.registry
            .lock()
            .ok()
            .and_then(|registry| {
                registry
                    .slots
                    .get(&self.info.session_id)
                    .map(|slot| slot.info.clone())
            })
            .unwrap_or_else(|| self.info.clone())
    }

    fn start_media(&mut self) -> Result<(), String> {
        if !self.is_active() {
            return Err("session cancelled".into());
        }
        let mut registry = self.registry.lock().map_err(|error| error.to_string())?;
        let slot = registry
            .slots
            .get_mut(&self.info.session_id)
            .ok_or("session expired")?;
        if slot.stream.is_none() {
            return Err("media connection already started".into());
        }
        slot.armed = true;
        Ok(())
    }

    fn input(&mut self, events: &[InputEvent]) -> Result<(), String> {
        if !self.is_active() {
            return Err("session cancelled".into());
        }
        self.worker
            .as_ref()
            .ok_or("session worker is closed")?
            .lock()
            .map_err(|error| error.to_string())?
            .input(events)
    }

    fn change_mode(
        &mut self,
        width: u32,
        height: u32,
        refresh: u32,
    ) -> Result<SessionMode, String> {
        Ok(self.reconfigure(Some((width, height, refresh)), None)?.mode)
    }

    fn quality(&mut self, bitrate_kbps: u32, fps: u32) -> Result<SessionVideo, String> {
        self.quality_mode(bitrate_kbps, fps, false)
    }

    fn quality_mode(
        &mut self,
        bitrate_kbps: u32,
        fps: u32,
        automatic: bool,
    ) -> Result<SessionVideo, String> {
        if !(500..=50_000).contains(&bitrate_kbps) || !(5..=60).contains(&fps) {
            return Err("invalid quality limits".into());
        }
        Ok(self
            .reconfigure(
                None,
                Some((fps.min(FPS), bitrate_kbps.min(BITRATE_KBPS), automatic)),
            )?
            .video)
    }

    fn feedback(&mut self, stats: andromon_net::ClientStats) {
        if let Ok(mut registry) = self.registry.lock()
            && let Some(slot) = registry.slots.get_mut(&self.info.session_id)
        {
            #[cfg(test)]
            {
                slot.decoded = stats.decoded;
            }
            if let Some(sender) = &slot.commands {
                let _ = sender.try_send(MediaCommand::Feedback(stats));
            }
        }
    }

    fn keyframe(&mut self) -> Result<(), String> {
        let registry = self.registry.lock().map_err(|error| error.to_string())?;
        let slot = registry
            .slots
            .get(&self.info.session_id)
            .filter(|slot| slot.armed)
            .ok_or("media has not connected")?;
        slot.keyframe_requested.store(true, Ordering::Release);
        Ok(())
    }

    fn fallback_media(&mut self) {
        if let Ok(registry) = self.registry.lock()
            && let Some(slot) = registry.slots.get(&self.info.session_id)
        {
            slot.fallback_requested.store(true, Ordering::Release);
            slot.keyframe_requested.store(true, Ordering::Release);
        }
    }
}

impl Lease {
    fn reconfigure(
        &self,
        mode: Option<(u32, u32, u32)>,
        quality: Option<(u32, u32, bool)>,
    ) -> Result<SessionInfo, String> {
        if !self.is_active() {
            return Err("session cancelled".into());
        }
        let (sender, info) = {
            let registry = self.registry.lock().map_err(|error| error.to_string())?;
            let slot = registry
                .slots
                .get(&self.info.session_id)
                .ok_or("session expired")?;
            (
                slot.commands.clone().ok_or("media has not connected")?,
                slot.info.clone(),
            )
        };
        let (width, height, refresh) =
            mode.unwrap_or((info.mode.w, info.mode.h, info.mode.refresh));
        let (fps, bitrate_kbps, _) =
            quality.unwrap_or((info.video.fps, info.video.bitrate_kbps, false));
        let (reply, result) = mpsc::sync_channel(1);
        let mut command = MediaCommand::Reconfigure(ModeChange {
            width,
            height,
            refresh,
            fps,
            bitrate_kbps,
            apply_display: mode.is_some(),
            automatic: quality.map(|(_, _, automatic)| automatic),
            reply: Some(reply),
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match sender.try_send(command) {
                Ok(()) => break,
                Err(TrySendError::Full(pending))
                    if Instant::now() < deadline && !self.cancelled.load(Ordering::Acquire) =>
                {
                    command = pending;
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(error) => return Err(error.to_string()),
            }
        }
        result
            .recv_timeout(Duration::from_secs(30))
            .map_err(|error| error.to_string())?
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Ok(mut registry) = self.registry.lock() {
            if let Some(slot) = registry.slots.get_mut(&self.info.session_id) {
                slot.control_alive = false;
                if !slot.media_running {
                    // Hold the registry lock through capture and display cleanup.
                    drop(registry.slots.remove(&self.info.session_id));
                }
            }
            drop(self.worker.take());
        }
    }
}

fn take_media(registry: &Mutex<Registry>, id: &str) -> Option<MediaResources> {
    let mut registry = registry.lock().ok()?;
    let slot = registry.slots.get_mut(id).filter(|slot| slot.armed)?;
    let stream = slot.stream.take()?;
    let first = slot.first_frame.take()?;
    slot.media_running = true;
    let (sender, commands) = mpsc::sync_channel(1);
    slot.commands = Some(sender);
    Some(MediaResources {
        session_id: id.to_owned(),
        stream,
        first,
        metadata: slot.metadata.clone(),
        cancelled: Arc::clone(&slot.cancelled),
        display: Arc::clone(&slot.display),
        commands,
        keyframe_requested: Arc::clone(&slot.keyframe_requested),
        fallback_requested: Arc::clone(&slot.fallback_requested),
    })
}

fn prepare_video(
    monitor: &crate::worker::WorkerMonitor,
    fps: u32,
    bitrate_kbps: u32,
    timeline: Option<&andromon_stream::VideoTimeline>,
) -> Result<(VideoStream, VideoFrame, VideoMetadata), String> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut retries = 0;
    let stream = loop {
        let started = match timeline {
            Some(timeline) => VideoStream::start_with_timeline(
                &monitor.device_name,
                bitrate_kbps * 1000,
                fps,
                timeline.clone(),
                (monitor.width, monitor.height),
            ),
            None => VideoStream::start(
                &monitor.device_name,
                bitrate_kbps * 1000,
                fps,
                (monitor.width, monitor.height),
            ),
        };
        match started {
            Ok(stream) => {
                if retries > 0 {
                    andromon_log::event!("andromon: capture became ready after {retries} retries");
                }
                break stream;
            }
            Err(_) if Instant::now() < deadline => {
                retries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    let first = stream
        .frames()
        .recv_timeout(Duration::from_secs(10))
        .map_err(|error| error.to_string())?;
    if !first.keyframe {
        return Err("first video frame is not an IDR".into());
    }
    let sps = first
        .nal_units
        .iter()
        .find(|nal| nal.first().is_some_and(|byte| byte & 0x1f == 7))
        .ok_or("missing SPS")?;
    let pps = first
        .nal_units
        .iter()
        .find(|nal| nal.first().is_some_and(|byte| byte & 0x1f == 8))
        .ok_or("missing PPS")?;
    if sps.len() < 4 {
        return Err("invalid SPS".into());
    }
    let profile = match sps[1] {
        66 => "baseline",
        77 => "main",
        100 => "high",
        _ => return Err("unsupported H.264 profile".into()),
    };
    let metadata = VideoMetadata {
        encoder: stream.encoder_name(),
        mirrored: monitor.mirrored,
        codec: "h264".into(),
        profile: profile.into(),
        level: format!("{}.{}", sps[3] / 10, sps[3] % 10),
        w: monitor.width,
        h: monitor.height,
        sar: "1:1".into(),
        fps,
        bitrate_kbps,
        sps_b64: STANDARD.encode(sps),
        pps_b64: STANDARD.encode(pps),
    };
    Ok((stream, first, metadata))
}

fn random_secret() -> String {
    let mut bytes = [0_u8; 32];
    OsRng.fill_bytes(&mut bytes);
    let mut secret = String::with_capacity(64);
    for byte in bytes {
        let _ = write!(secret, "{byte:02x}");
    }
    secret
}

fn monitor_identity(client_id: &str) -> windows::core::GUID {
    use sha2::{Digest, Sha256};
    let digest: [u8; 32] = Sha256::digest(client_id.as_bytes()).into();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    windows::core::GUID::from_u128(u128::from_be_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use andromon_proto::{
        Channel, Frame, FrameDecoder, TYPE_CONTROL_JSON, TYPE_VIDEO_FRAME, TYPE_VIDEO_META,
    };
    use openh264::formats::YUVSource;
    use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
    use tokio::{io::AsyncWriteExt, net::TcpStream};
    use tokio_rustls::TlsConnector;

    #[test]
    fn monitor_identity_is_stable_and_separates_clients() {
        assert_eq!(monitor_identity("tablet-a"), monitor_identity("tablet-a"));
        assert_ne!(monitor_identity("tablet-a"), monitor_identity("tablet-b"));
    }

    #[test]
    #[ignore = "temporarily activates VDD and captures a real frame on the interactive desktop"]
    fn starts_and_releases_a_real_vdd_session() {
        let before = andromon_display::enumerate_monitors().expect("enumerate initial monitors");
        let runtime = HostRuntime::new(44778).unwrap();
        let session = runtime.start("local-test").expect("start VDD session");
        let info = session.info();
        assert!(info.mode.w > 0 && info.mode.h > 0);
        println!("captured_and_encoded={}x{}", info.mode.w, info.mode.h);
        drop(session);
        let after = andromon_display::enumerate_monitors().expect("enumerate restored monitors");
        assert_eq!(before, after, "original monitor layout should be restored");
    }

    #[test]
    #[ignore = "temporarily uses three VDD targets; verifies cleanup retains two independent leases"]
    fn reconcile_preserves_leased_displays() {
        let before = andromon_display::enumerate_monitors().unwrap();
        let runtime = HostRuntime::new(44778).unwrap();
        let a = runtime.start("cleanup-tablet-a").unwrap();
        let b = runtime.start("cleanup-tablet-b").unwrap();
        if runtime.hotplug.is_some() {
            let target = runtime
                .registry
                .lock()
                .unwrap()
                .slots
                .values()
                .find(|slot| slot.client_id == "cleanup-tablet-b")
                .unwrap()
                .target
                .clone();
            assert_eq!(runtime.reconcile_displays().unwrap(), 0);
            drop(a);
            assert!(b.is_active());
            assert!(andromon_display::session_source_for(&target).is_ok());
            assert_eq!(runtime.session_status().len(), 1);
            drop(b);
            let deadline = Instant::now() + Duration::from_secs(5);
            while andromon_display::enumerate_monitors().unwrap() != before
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(25));
            }
            assert_eq!(andromon_display::enumerate_monitors().unwrap(), before);
            println!("HOTPLUG_SESSION_REMOVAL_PRESERVES_OTHER_LEASE=passed");
            return;
        }
        let extra = andromon_display::ActiveVdd::activate_for(&runtime.targets[2]).unwrap();
        assert_eq!(runtime.reconcile_displays().unwrap(), 1);
        let active = andromon_display::display_paths()
            .unwrap()
            .into_iter()
            .filter(|path| {
                path.active
                    && path
                        .target_device_path
                        .to_ascii_uppercase()
                        .contains("DISPLAY#MTT1337#")
            })
            .count();
        assert_eq!(active, 2);
        assert_eq!(runtime.session_status().len(), 2);
        assert_eq!(runtime.reconcile_displays().unwrap(), 0);
        drop(extra);
        drop(a);
        assert_eq!(runtime.session_status().len(), 1);
        assert_eq!(runtime.reconcile_displays().unwrap(), 0);
        drop(b);
        assert_eq!(andromon_display::enumerate_monitors().unwrap(), before);
        println!("VDD_RECONCILE_TWO_LEASES_AND_UNUSED_TARGET=passed");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "temporarily activates VDD and streams a real frame over loopback TLS"]
    async fn streams_and_decodes_a_real_vdd_frame() {
        crate::configure_test_encoder();
        let before = andromon_display::enumerate_monitors().unwrap();
        let dir =
            std::env::temp_dir().join(format!("andromon-real-stream-test-{}", std::process::id()));
        let identity = andromon_trust::HostIdentity::load_or_create(&dir).unwrap();
        let tls = HostTls::from_identity(&identity, "127.0.0.1".parse().unwrap()).unwrap();
        let mut roots = RootCertStore::empty();
        roots.add(tls.certificate().clone()).unwrap();
        let connector = TlsConnector::from(Arc::new(
            ClientConfig::builder()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        ));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let runtime = Arc::new(HostRuntime::new(addr.port()).unwrap());
        let server_runtime = Arc::clone(&runtime);
        let server = tokio::spawn(async move { server_runtime.serve_media(listener, &tls).await });
        let mut session = runtime.start("local-test").expect("start VDD session");
        let mut info = session.info();
        let epoch = runtime
            .registry
            .lock()
            .unwrap()
            .slots
            .get(&info.session_id)
            .unwrap()
            .stream
            .as_ref()
            .unwrap()
            .capture_epoch();
        session.start_media().unwrap();
        let socket = TcpStream::connect(addr).await.unwrap();
        let mut client = connector
            .connect(
                ServerName::try_from("localhost").unwrap().to_owned(),
                socket,
            )
            .await
            .unwrap();
        let binding = format!(
            "{{\"t\":\"media_bind\",\"session_id\":\"{}\"}}",
            info.session_id
        );
        let wire = Frame::new(Channel::Media, TYPE_CONTROL_JSON, binding.into_bytes())
            .unwrap()
            .encode(Channel::Media)
            .unwrap();
        client.write_all(&wire).await.unwrap();
        let mut decoder = FrameDecoder::new(Channel::Media);
        let frames = crate::soak::first_frames(&mut client, &mut decoder).await;
        assert_eq!(frames[0].message_type, TYPE_VIDEO_META);
        crate::soak::verify_encoder(&frames[0].payload);
        assert_eq!(frames[1].message_type, TYPE_VIDEO_FRAME);
        let (_, annex_b) = crate::soak::annex_b(&frames[1].payload);
        let mut video = openh264::decoder::Decoder::new().unwrap();
        let picture = video.decode(&annex_b).unwrap().unwrap();
        assert_eq!(
            picture.dimensions(),
            (info.mode.w as usize, info.mode.h as usize)
        );
        if let Ok(mode) = std::env::var("ANDROMON_STREAM_MODE") {
            let (width, height) = mode.split_once('x').expect("WIDTHxHEIGHT mode");
            info.mode = crate::soak::select_mode(
                &mut *session,
                &mut client,
                &mut decoder,
                &mut video,
                width.parse().unwrap(),
                height.parse().unwrap(),
            )
            .await;
        }
        println!("streamed_and_decoded={}x{}", info.mode.w, info.mode.h);
        if let Ok(seconds) = std::env::var("ANDROMON_STREAM_SECONDS") {
            let seconds = seconds.parse::<u64>().expect("invalid soak duration");
            assert!((1..=3600).contains(&seconds));
            crate::soak::verify_stream(
                &mut client,
                &mut decoder,
                &mut video,
                epoch,
                &info.mode,
                seconds,
            )
            .await;
        }
        drop(client);
        drop(session);
        server.abort();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if before == andromon_display::enumerate_monitors().unwrap() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("display and capture were not released");
    }
}
