//! Full TLS clients sharing the real VDD pool, with distinct independently decoded pictures.
#![allow(unsafe_code)]
use super::*;
use andromon_net::{SessionFactory, SessionStartError};
use std::time::Instant;
use windows::Win32::{
    Foundation::POINT,
    UI::Input::KeyboardAndMouse::GetAsyncKeyState,
    UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos},
};

struct Restore(POINT);
impl Drop for Restore {
    fn drop(&mut self) {
        unsafe {
            let _ = SetCursorPos(self.0.x, self.0.y);
        }
    }
}

const A: &str = "1111111111111111";
const B: &str = "2222222222222222";

pub(super) struct Client {
    control: Peer,
    media: Peer,
    token: String,
    decoder: openh264::decoder::Decoder,
    metadata: Value,
    frames: u32,
}
impl Client {
    pub(super) async fn connect(
        connector: &TlsConnector,
        control_address: SocketAddr,
        media_address: SocketAddr,
        presenter: &CodePresenter,
        id: &str,
        token: Option<String>,
    ) -> Self {
        let mut control = Peer::connect(connector, control_address, Channel::Control).await;
        control
            .send(json!({"t":"hello","proto":1,"client_id":id}))
            .await;
        assert_eq!(control.json().await["max_sessions"], 4);
        let token = if let Some(token) = token {
            token
        } else {
            control
                .send(json!({"t":"pair_request","name":format!("Native {id}"),"device_id":id}))
                .await;
            assert_eq!(control.json().await["t"], "pair_challenge");
            let code = presenter.0.lock().unwrap().as_ref().unwrap().code.clone();
            control.send(json!({"t":"pair_confirm","code":code})).await;
            let paired = control.json().await;
            assert_eq!(paired["t"], "pair_ok");
            paired["token"].as_str().unwrap().to_owned()
        };
        control
            .send(json!({"t":"auth","client_id":id,"token":token}))
            .await;
        let ready = control.json().await;
        assert_eq!(ready["t"], "ready");
        control.send(json!({"t":"start_media"})).await;
        assert_eq!(control.json().await["t"], "media_ready");
        let mut media = Peer::connect(connector, media_address, Channel::Media).await;
        media
            .send(json!({"t":"media_bind","session_id":ready["session_id"]}))
            .await;
        Self {
            control,
            media,
            token,
            decoder: openh264::decoder::Decoder::new().unwrap(),
            metadata: Value::Null,
            frames: 0,
        }
    }
    pub(super) async fn ping(&mut self) {
        self.control.send(json!({"t":"ping","ts":0})).await;
        assert_eq!(self.response().await["t"], "pong");
    }
    pub(super) async fn input(&mut self, events: Value) {
        self.control.send(json!({"t":"input","ev":events})).await;
        self.ping().await;
    }
    pub(super) async fn mode(&mut self, w: u32, h: u32) {
        self.control
            .send(json!({"t":"mode_request","w":w,"h":h,"refresh":60}))
            .await;
        let response = self.response().await;
        assert_eq!(response["t"], "mode_changed", "mode response: {response}");
    }
    pub(super) async fn sample(&mut self) -> u8 {
        Self::read_sample(
            &mut self.media,
            &mut self.decoder,
            &mut self.metadata,
            &mut self.frames,
        )
        .await
    }
    async fn response(&mut self) -> Value {
        loop {
            tokio::select! {
                response = self.control.json() => return response,
                _ = Self::read_sample(&mut self.media, &mut self.decoder, &mut self.metadata, &mut self.frames) => {}
            }
        }
    }
    async fn read_sample(
        media: &mut Peer,
        decoder: &mut openh264::decoder::Decoder,
        metadata: &mut Value,
        frames: &mut u32,
    ) -> u8 {
        loop {
            let frame = media.frame().await;
            match frame.message_type {
                TYPE_VIDEO_META => {
                    *metadata = serde_json::from_slice(&frame.payload).unwrap();
                    *decoder = openh264::decoder::Decoder::new().unwrap();
                }
                TYPE_VIDEO_FRAME => {
                    let (_, bytes) = crate::soak::annex_b(&frame.payload);
                    if let Some(picture) = decoder.decode(&bytes).unwrap() {
                        assert_eq!(
                            picture.dimensions(),
                            (
                                usize::try_from(metadata["w"].as_u64().unwrap()).unwrap(),
                                usize::try_from(metadata["h"].as_u64().unwrap()).unwrap()
                            )
                        );
                        let (width, height) = picture.dimensions();
                        let stride = picture.strides().0;
                        *frames += 1;
                        return picture.y()[height / 20 * stride + width / 2];
                    }
                }
                _ => {}
            }
        }
    }
    pub(super) async fn stop(mut self) {
        self.control.send(json!({"t":"stop_media"})).await;
    }
}

async fn keep_video<F: std::future::Future>(
    a: &mut Client,
    b: &mut Client,
    operation: F,
) -> F::Output {
    tokio::pin!(operation);
    loop {
        tokio::select! {
            result = &mut operation => return result,
            _ = a.sample() => {},
            _ = b.sample() => {},
        }
    }
}

fn active_targets() -> Vec<String> {
    andromon_display::display_paths()
        .unwrap()
        .into_iter()
        .filter(|p| {
            p.active && andromon_display::is_managed_monitor(&p.target_device_path, &p.target_name)
        })
        .map(|p| p.target_device_path)
        .collect()
}
fn source(target: &str) -> String {
    andromon_display::session_source_for(target)
        .unwrap()
        .device_name
}

async fn images(a: &mut Client, b: &mut Client, seconds: u64) {
    let start = Instant::now();
    let mut valid_a = false;
    let mut valid_b = false;
    let mut last = (0, 0);
    let mut ping = Instant::now();
    while start.elapsed() < Duration::from_secs(seconds) {
        let (dark, bright) = tokio::join!(a.sample(), b.sample());
        last = (dark, bright);
        valid_a |= dark < 80;
        valid_b |= bright > 160;
        if ping.elapsed() >= Duration::from_secs(1) {
            a.ping().await;
            b.ping().await;
            ping = Instant::now();
        }
    }
    assert!(
        valid_a && valid_b,
        "distinct pictures: a={valid_a} b={valid_b} last_luma={last:?} a_mode={} b_mode={}",
        a.metadata,
        b.metadata
    );
}

#[allow(clippy::too_many_lines)]
pub(super) async fn verify(
    runtime: &Arc<HostRuntime>,
    connector: &TlsConnector,
    control_address: SocketAddr,
    media_address: SocketAddr,
    presenter: &CodePresenter,
    trust: &Arc<Mutex<TrustStore>>,
    before: &[andromon_display::MonitorDescriptor],
) {
    assert_eq!(
        runtime.capacity(),
        4,
        "multi-client test requires capacity for four independent displays"
    );
    assert!(unsafe { GetAsyncKeyState(0x87) } >= 0, "F24 already held");
    let mut cursor = POINT::default();
    unsafe {
        GetCursorPos(&raw mut cursor).unwrap();
    }
    let _cursor = Restore(cursor);
    let mut a = Client::connect(
        connector,
        control_address,
        media_address,
        presenter,
        A,
        None,
    )
    .await;
    let mut target_a = active_targets().pop().unwrap();
    a.mode(1280, 800).await;
    let mut b = Client::connect(
        connector,
        control_address,
        media_address,
        presenter,
        B,
        None,
    )
    .await;
    b.mode(1024, 768).await;
    let target_b = active_targets()
        .into_iter()
        .find(|t| t != &target_a)
        .unwrap();
    let source_a = source(&target_a);
    let source_b = source(&target_b);
    assert_ne!(source_a, source_b);
    let pattern_a = crate::soak::Pattern::start_for(&source_a, 0x0010_1010).unwrap();
    let pattern_b = crate::soak::Pattern::start_for(&source_b, 0x00e0_e0e0).unwrap();
    a.control.send(json!({"t":"cmd","name":"keyframe"})).await;
    b.control.send(json!({"t":"cmd","name":"keyframe"})).await;
    images(&mut a, &mut b, 10).await;
    assert!(
        a.frames >= 150 && b.frames >= 150,
        "both streams must advance concurrently"
    );
    assert_eq!(a.metadata["w"], 1280);
    assert_eq!(b.metadata["w"], 1024);
    println!(
        "MULTI_DISTINCT_H264=passed frames_a={} frames_b={}",
        a.frames, b.frames
    );

    // Fill the remaining pool without changing the display count or restarting its adapter.
    let extra_runtime = Arc::clone(runtime);
    let c = keep_video(
        &mut a,
        &mut b,
        tokio::task::spawn_blocking(move || extra_runtime.start("3333333333333333")),
    )
    .await
    .unwrap()
    .unwrap();
    a.ping().await;
    b.ping().await;
    let extra_runtime = Arc::clone(runtime);
    let d = keep_video(
        &mut a,
        &mut b,
        tokio::task::spawn_blocking(move || extra_runtime.start("4444444444444444")),
    )
    .await
    .unwrap()
    .unwrap();
    a.ping().await;
    b.ping().await;
    assert!(matches!(
        runtime.start("5555555555555555"),
        Err(SessionStartError::Busy)
    ));
    assert!(matches!(runtime.start(A), Err(SessionStartError::Busy)));
    assert_eq!(active_targets().len(), 4);
    keep_video(
        &mut a,
        &mut b,
        tokio::task::spawn_blocking(move || {
            drop(c);
            drop(d);
        }),
    )
    .await
    .unwrap();
    images(&mut a, &mut b, 1).await;
    println!("MULTI_FOUR_TARGET_LIMIT=passed");
    assert_eq!(
        (b.metadata["w"].as_u64(), b.metadata["h"].as_u64()),
        (Some(1024), Some(768))
    );

    a.control.send(json!({"t":"quality","max_bitrate_kbps":1500,"max_fps":15,"codec":"h264","automatic":false})).await;
    let response = a.response().await;
    assert_eq!(
        response["t"], "video_params",
        "quality response: {response}"
    );
    images(&mut a, &mut b, 1).await;
    assert_eq!(a.metadata["bitrate_kbps"], 1500);
    assert_eq!(b.metadata["bitrate_kbps"], 12000);
    a.mode(800, 600).await;
    target_a = active_targets()
        .into_iter()
        .find(|t| t != &target_b)
        .unwrap();
    pattern_a.move_to_source(&source(&target_a)).unwrap();
    images(&mut a, &mut b, 1).await;
    assert_eq!(a.metadata["w"], 800);
    assert_eq!(b.metadata["w"], 1024);
    println!("MULTI_MODE_QUALITY_ISOLATION=passed");

    // This mode is absent from the upstream default list: only A is recreated.
    let b_bounds = andromon_display::enumerate_monitors()
        .unwrap()
        .into_iter()
        .find(|m| m.device_name == source_b)
        .unwrap();
    a.mode(1024, 600).await;
    target_a = active_targets()
        .into_iter()
        .find(|t| t != &target_b)
        .unwrap();
    pattern_a.move_to_source(&source(&target_a)).unwrap();
    images(&mut a, &mut b, 1).await;
    assert_eq!(a.metadata["w"], 1024);
    assert_eq!(a.metadata["h"], 600);
    assert_eq!(source(&target_b), source_b);
    let monitors = andromon_display::enumerate_monitors().unwrap();
    let b_after = monitors.iter().find(|m| m.device_name == source_b).unwrap();
    // Windows closes the desktop gap when A departs. B can move, but its source,
    // size and stream must survive; physical paths must remain unchanged.
    assert_eq!(
        (
            b_after.rect.right - b_after.rect.left,
            b_after.rect.bottom - b_after.rect.top,
            b_after.primary
        ),
        (
            b_bounds.rect.right - b_bounds.rect.left,
            b_bounds.rect.bottom - b_bounds.rect.top,
            b_bounds.primary
        )
    );
    assert!(before.iter().all(|physical| monitors.contains(physical)));
    println!("MULTI_CUSTOM_MODE_RECREATION_ISOLATION=passed");

    for (client, target) in [(&mut a, &target_a), (&mut b, &target_b)] {
        client
            .input(json!([{"k":"touch","id":1,"action":"move","x":0.5,"y":0.5}]))
            .await;
        let monitor = andromon_display::enumerate_monitors()
            .unwrap()
            .into_iter()
            .find(|m| m.device_name == source(target))
            .unwrap();
        let mut point = POINT::default();
        unsafe {
            GetCursorPos(&raw mut point).unwrap();
        }
        assert!(
            point.x >= monitor.rect.left
                && point.x < monitor.rect.right
                && point.y >= monitor.rect.top
                && point.y < monitor.rect.bottom
        );
        client
            .input(json!([{"k":"key","vk":135,"action":"down"}]))
            .await;
    }
    let token = a.token.clone();
    drop(pattern_a);
    a.stop().await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while runtime.session_status().len() != 1 && Instant::now() < deadline {
        b.ping().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(runtime.session_status().len(), 1);
    assert!(
        unsafe { GetAsyncKeyState(0x87) } < 0,
        "disconnecting A must not release B's F24"
    );
    b.input(json!([{"k":"key","vk":135,"action":"up"}])).await;
    assert!(unsafe { GetAsyncKeyState(0x87) } >= 0);
    // Windows may reposition application windows when closing a desktop gap.
    // Put fresh test content on B's current source and require it on the same
    // media connection, rather than accepting a queued frame from before removal.
    pattern_b.move_to_source(&source(&target_b)).unwrap();
    b.control.send(json!({"t":"cmd","name":"keyframe"})).await;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if b.sample().await > 160 {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "B did not deliver fresh content after A disconnected"
        );
        b.ping().await;
    }
    assert_eq!(active_targets(), vec![target_b.clone()]);
    println!("MULTI_INPUT_AND_DISCONNECT_ISOLATION=passed");

    let mut a = Client::connect(
        connector,
        control_address,
        media_address,
        presenter,
        A,
        Some(token),
    )
    .await;
    assert!(trust.lock().unwrap().revoke(B).unwrap());
    runtime.disconnect(B).unwrap();
    let token_b = b.token.clone();
    let mut byte = [0];
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), b.control.socket.read(&mut byte))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    drop(b);
    drop(pattern_b);
    let mut revoked = Peer::connect(connector, control_address, Channel::Control).await;
    revoked
        .send(json!({"t":"hello","proto":1,"client_id":B}))
        .await;
    revoked.json().await;
    revoked
        .send(json!({"t":"auth","client_id":B,"token":token_b}))
        .await;
    assert_eq!(revoked.json().await["err"], "E_AUTH");
    a.ping().await;
    a.sample().await;
    a.stop().await;
    super::wait_restored(before).await;
    println!("MULTI_RECONNECT_REVOKE_ISOLATION=passed");
}
