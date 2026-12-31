//! Native host acceptance tests. No Android client is needed to exercise its wire contract.
use crate::runtime::HostRuntime;
use andromon_net::{HostInfo, PairingPresentation, PairingPresenter};
use andromon_proto::{
    Channel, Frame, FrameDecoder, TYPE_CONTROL_JSON, TYPE_VIDEO_FRAME, TYPE_VIDEO_META,
};
use andromon_security::HostTls;
use andromon_trust::{HostIdentity, TrustStore};
use openh264::formats::YUVSource;
use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::{TlsConnector, client::TlsStream};

mod live;
mod multiple;
mod projection;
mod udp;

#[derive(Default)]
struct CodePresenter(Mutex<Option<PairingPresentation>>);
impl PairingPresenter for CodePresenter {
    fn present(&self, request: &PairingPresentation) {
        *self.0.lock().unwrap() = Some(request.clone());
    }
}

struct Peer {
    socket: TlsStream<TcpStream>,
    channel: Channel,
    decoder: FrameDecoder,
    pending: VecDeque<Frame>,
    last_video: Option<(u64, u32)>,
    sent_mid: u64,
}
impl Peer {
    async fn connect(connector: &TlsConnector, address: SocketAddr, channel: Channel) -> Self {
        let socket = connector
            .connect(
                ServerName::try_from("localhost").unwrap().to_owned(),
                TcpStream::connect(address).await.unwrap(),
            )
            .await
            .unwrap();
        Self {
            socket,
            channel,
            decoder: FrameDecoder::new(channel),
            pending: VecDeque::new(),
            last_video: None,
            sent_mid: 0,
        }
    }
    async fn send(&mut self, mut value: Value) {
        if self.channel == Channel::Control {
            self.sent_mid += 1;
            value["mid"] = json!(self.sent_mid);
        }
        let frame = Frame::new(
            self.channel,
            TYPE_CONTROL_JSON,
            serde_json::to_vec(&value).unwrap(),
        )
        .unwrap();
        self.socket
            .write_all(&frame.encode(self.channel).unwrap())
            .await
            .unwrap();
    }
    async fn frame(&mut self) -> Frame {
        tokio::time::timeout(Duration::from_secs(20), async {
            let mut buffer = vec![0; 65536];
            loop {
                if let Some(frame) = self.pending.pop_front() {
                    if frame.message_type == TYPE_VIDEO_FRAME {
                        let pts = u64::from_be_bytes(frame.payload[..8].try_into().unwrap());
                        let sequence = u32::from_be_bytes(frame.payload[8..12].try_into().unwrap());
                        if let Some((previous, number)) = self.last_video {
                            assert!(
                                pts > previous,
                                "video timestamp went backwards after reconfiguration"
                            );
                            assert!(
                                (1..=0x7fff_ffff).contains(&sequence.wrapping_sub(number)),
                                "video sequence was reused"
                            );
                        }
                        self.last_video = Some((pts, sequence));
                    }
                    return frame;
                }
                let count = self.socket.read(&mut buffer).await.unwrap();
                assert_ne!(count, 0, "host disconnected");
                self.pending
                    .extend(self.decoder.push(&buffer[..count]).unwrap());
            }
        })
        .await
        .expect("host response timed out")
    }
    async fn json(&mut self) -> Value {
        let frame = self.frame().await;
        assert_eq!(frame.message_type, TYPE_CONTROL_JSON);
        serde_json::from_slice(&frame.payload).unwrap()
    }
    async fn expect_video_mode(&mut self, width: u32, height: u32) -> Value {
        loop {
            let frame = self.frame().await;
            if frame.message_type != TYPE_VIDEO_META {
                continue;
            }
            let metadata: Value = serde_json::from_slice(&frame.payload).unwrap();
            crate::soak::verify_encoder(&frame.payload);
            assert_eq!(metadata["w"], width);
            assert_eq!(metadata["h"], height);
            let first = self.frame().await;
            assert_eq!(first.message_type, TYPE_VIDEO_FRAME);
            assert_eq!(first.payload[12] & 1, 1, "new mode must start with an IDR");
            let (_, bytes) = crate::soak::annex_b(&first.payload);
            let mut decoder = openh264::decoder::Decoder::new().unwrap();
            assert_eq!(
                decoder.decode(&bytes).unwrap().unwrap().dimensions(),
                (width as usize, height as usize)
            );
            println!(
                "MODE_DECODED={width}x{height} encoder={}",
                metadata["encoder"]
            );
            return metadata;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "temporarily activates VDD and tests pairing, TLS, rotation, reconnect and revocation"]
#[allow(clippy::too_many_lines)]
async fn full_host_protocol_and_mode_changes() {
    crate::configure_test_encoder();
    let before = andromon_display::enumerate_monitors().unwrap();
    let dir = std::env::temp_dir().join(format!("andromon-e2e-{}", std::process::id()));
    andromon_log::configure(dir.join("native-test.log"), true).unwrap();
    println!("E2E_DIAGNOSTICS={}", dir.join("native-test.log").display());
    let identity = HostIdentity::load_or_create(&dir).unwrap();
    let tls = HostTls::from_identity(&identity, "127.0.0.1".parse().unwrap()).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(tls.certificate().clone()).unwrap();
    let connector = TlsConnector::from(Arc::new(
        ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ));
    let media_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let media_address = media_listener.local_addr().unwrap();
    let control_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let control_address = control_listener.local_addr().unwrap();
    let runtime = Arc::new(HostRuntime::new(media_address.port()).unwrap());
    let media_runtime = Arc::clone(&runtime);
    let media_tls = tls.clone();
    let media_server =
        tokio::spawn(async move { media_runtime.serve_media(media_listener, &media_tls).await });
    let trust = Arc::new(Mutex::new(TrustStore::load_or_create(&dir).unwrap()));
    let presenter = Arc::new(CodePresenter::default());
    let mut host = HostInfo::new("aabbccdd".into(), "Acceptance test".into(), true)
        .with_trust_store(Arc::clone(&trust))
        .with_pairing_presenter(presenter.clone())
        .with_session_factory(runtime.clone());
    host.max_sessions = runtime.capacity();
    let control_server =
        tokio::spawn(
            async move { andromon_net::serve_tls_forever(control_listener, host, &tls).await },
        );
    let mut control = Peer::connect(&connector, control_address, Channel::Control).await;
    control
        .send(json!({"t":"hello","mid":1,"proto":1,"client_id":"a1b2c3d4e5f60718"}))
        .await;
    assert_eq!(control.json().await["paired"], false);
    control.send(json!({"t":"pair_request","mid":2,"name":"Acceptance tablet","device_id":"a1b2c3d4e5f60718"})).await;
    assert_eq!(control.json().await["t"], "pair_challenge");
    let code = presenter.0.lock().unwrap().as_ref().unwrap().code.clone();
    control
        .send(json!({"t":"pair_confirm","mid":3,"code":code}))
        .await;
    let paired = control.json().await;
    assert_eq!(paired["t"], "pair_ok");
    let token = paired["token"].as_str().unwrap().to_owned();
    control
        .send(json!({"t":"auth","mid":4,"client_id":"a1b2c3d4e5f60718","token":token}))
        .await;
    let ready = control.json().await;
    assert_eq!(ready["t"], "ready");
    let secret = ready["session_id"].as_str().unwrap().to_owned();
    control.send(json!({"t":"start_media","mid":5})).await;
    assert_eq!(control.json().await["t"], "media_ready");
    let mut media = Peer::connect(&connector, media_address, Channel::Media).await;
    media
        .send(json!({"t":"media_bind","session_id":secret}))
        .await;
    media
        .expect_video_mode(
            ready["mode"]["w"].as_u64().unwrap().try_into().unwrap(),
            ready["mode"]["h"].as_u64().unwrap().try_into().unwrap(),
        )
        .await;
    let pattern = crate::soak::Pattern::start().unwrap();
    verify_modes(&mut control, &mut media).await;
    verify_quality_and_recovery(&mut control, &mut media).await;
    verify_adaptive_quality(&mut control, &mut media).await;
    verify_large_mode_at_each_quality(&mut control, &mut media).await;
    verify_keyboard_input(&mut control).await;
    verify_touch_coordinates(&mut control).await;
    if std::env::var_os("ANDROMON_TEST_CLONE").is_some() {
        projection::verify(&mut control, &mut media, &pattern).await;
    }
    drop(pattern);
    control.send(json!({"t":"stop_media","mid":21})).await;
    drop(media);
    drop(control);
    wait_restored(&before).await;
    verify_reconnect(
        &connector,
        control_address,
        &token,
        &trust,
        &runtime,
        &before,
    )
    .await;
    udp::verify(&runtime, &connector, media_address).await;
    wait_restored(&before).await;
    if runtime.capacity() >= 4 {
        multiple::verify(
            &runtime,
            &connector,
            control_address,
            media_address,
            &presenter,
            &trust,
            &before,
        )
        .await;
    } else {
        use andromon_net::{SessionFactory, SessionStartError};
        let first = runtime.start("single-limit-a").unwrap();
        assert_eq!(runtime.capacity(), 1);
        assert!(matches!(
            runtime.start("single-limit-b"),
            Err(SessionStartError::Busy)
        ));
        assert!(first.is_active());
        assert_eq!(runtime.session_status().len(), 1);
        drop(first);
        wait_restored(&before).await;
        println!("SINGLE_TARGET_LIMIT_AND_FIRST_SESSION_PRESERVED=passed");
    }
    control_server.abort();
    media_server.abort();
    std::fs::remove_dir_all(dir).unwrap();
    println!("FULL_HOST_PROTOCOL=passed");
}

async fn verify_modes(control: &mut Peer, media: &mut Peer) {
    control
        .send(json!({"t":"mode_request","mid":6,"w":3,"h":3,"refresh":60}))
        .await;
    assert_eq!(control.json().await["err"], "E_MODE");
    let mut modes = Vec::new();
    if std::env::var_os("ANDROMON_TABLET_MODES").is_some() {
        modes.extend([
            (800, 600),
            (1024, 600),
            (1024, 768),
            (1280, 720),
            (1280, 800),
            (800, 1280),
            (1366, 768),
            (768, 1366),
            (1440, 900),
            (1600, 900),
            (1920, 1200),
        ]);
    }
    modes.extend([(2560, 1440), (1080, 1920), (1920, 1080)]);
    for (index, (width, height)) in modes.into_iter().enumerate() {
        control
            .send(json!({"t":"mode_request","mid":7+index,"w":width,"h":height,"refresh":60}))
            .await;
        let reply = control.json().await;
        assert_eq!(reply["t"], "mode_changed", "mode {width}x{height}: {reply}");
        assert_eq!(reply["w"], width);
        assert_eq!(reply["h"], height);
        media.expect_video_mode(width, height).await;
    }
}

async fn verify_large_mode_at_each_quality(control: &mut Peer, media: &mut Peer) {
    for (bitrate, fps) in [(1500, 15), (4000, 20), (12000, 30)] {
        control.send(json!({"t":"quality","max_bitrate_kbps":bitrate,"max_fps":fps,"codec":"h264","automatic":false})).await;
        assert_eq!(control.json().await["t"], "video_params");
        media.expect_video_mode(1920, 1080).await;
        for (width, height) in [(1280, 800), (1920, 1200), (1280, 800), (1920, 1080)] {
            control
                .send(json!({"t":"mode_request","w":width,"h":height,"refresh":60}))
                .await;
            let reply = control.json().await;
            assert_eq!(
                reply["t"], "mode_changed",
                "{width}x{height} at {bitrate}/{fps}: {reply}"
            );
            media.expect_video_mode(width, height).await;
        }
        println!("LARGE_MODE_QUALITY={bitrate}/{fps} passed");
    }
}

async fn verify_quality_and_recovery(control: &mut Peer, media: &mut Peer) {
    control
        .send(json!({"t":"quality","mid":11,"max_bitrate_kbps":4000,"max_fps":20,"codec":"h264"}))
        .await;
    let reply = control.json().await;
    assert_eq!(reply["t"], "video_params");
    assert_eq!(reply["fps"], 20);
    assert_eq!(reply["bitrate_kbps"], 4000);
    media.expect_video_mode(1920, 1080).await;
    control
        .send(json!({"t":"cmd","mid":12,"name":"keyframe"}))
        .await;
    for _ in 0..120 {
        let frame = media.frame().await;
        if frame.message_type == TYPE_VIDEO_FRAME && frame.payload[12] & 1 == 1 {
            println!("QUALITY_AND_KEYFRAME_RECOVERY=passed");
            return;
        }
    }
    panic!("keyframe request did not produce an IDR");
}

async fn verify_adaptive_quality(control: &mut Peer, media: &mut Peer) {
    control.send(json!({"t":"quality","max_bitrate_kbps":12000,"max_fps":30,"codec":"h264","automatic":true})).await;
    assert_eq!(control.json().await["t"], "video_params");
    media.expect_video_mode(1920, 1080).await;
    tokio::time::sleep(Duration::from_millis(2100)).await;
    control.send(json!({"t":"stats","fps":15,"decoded":60,"dropped":0,"queue_ms":600,"rtt_ms":30,"jitter_ms":0})).await;
    // Keyframe recovery must not compete with feedback for a bounded command slot.
    for _ in 0..24 {
        control.send(json!({"t":"cmd","name":"keyframe"})).await;
    }
    control.send(json!({"t":"ping","ts":2})).await;
    assert_eq!(
        control.json().await["t"],
        "pong",
        "keyframe burst must not produce E_NOT_READY"
    );
    let changed = media.expect_video_mode(1920, 1080).await;
    assert_eq!(changed["bitrate_kbps"], 6000);
    // A manual profile must remain selected even when feedback is bad.
    control.send(json!({"t":"quality","max_bitrate_kbps":4000,"max_fps":20,"codec":"h264","automatic":false})).await;
    assert_eq!(control.json().await["t"], "video_params");
    let manual = media.expect_video_mode(1920, 1080).await;
    assert_eq!(manual["bitrate_kbps"], 4000);
    control.send(json!({"t":"stats","fps":1,"decoded":61,"dropped":20,"queue_ms":1000,"rtt_ms":500,"jitter_ms":100})).await;
    control.send(json!({"t":"ping","ts":1})).await;
    assert_eq!(control.json().await["t"], "pong");
    println!("ADAPTIVE_QUALITY_AND_MANUAL_OVERRIDE=passed");
}

#[allow(unsafe_code)]
async fn verify_keyboard_input(control: &mut Peer) {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    // SAFETY: this reads the unused F24 key before injecting it into this test session.
    assert!(
        unsafe { GetAsyncKeyState(0x87) } >= 0,
        "F24 was already pressed"
    );
    for (mid, action, pressed) in [(13, "down", true), (15, "up", false)] {
        control
            .send(json!({"t":"input","mid":mid,"ev":[{"k":"key","vk":135,"action":action}]}))
            .await;
        control.send(json!({"t":"ping","mid":mid+1,"ts":0})).await;
        assert_eq!(control.json().await["t"], "pong");
        // SAFETY: no key other than the dedicated F24 test key is queried or changed.
        assert_eq!(unsafe { GetAsyncKeyState(0x87) } < 0, pressed);
    }
    println!("TLS_KEYBOARD_INPUT=passed");
}

#[allow(unsafe_code)]
async fn verify_touch_coordinates(control: &mut Peer) {
    use windows::Win32::{
        Foundation::POINT,
        UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos},
    };
    struct RestoreCursor(POINT);
    impl Drop for RestoreCursor {
        fn drop(&mut self) {
            // SAFETY: restore the position captured immediately before this test's input.
            unsafe {
                let _ = SetCursorPos(self.0.x, self.0.y);
            }
        }
    }
    let vdd = andromon_display::session_source().expect("active VDD");
    let monitor = andromon_display::enumerate_monitors()
        .unwrap()
        .into_iter()
        .find(|monitor| !monitor.primary && monitor.device_name == vdd.device_name)
        .expect("test VDD monitor");
    let mut previous = POINT::default();
    // SAFETY: the output point is valid; the test clicks only its own window on the virtual screen.
    unsafe {
        GetCursorPos(&raw mut previous).unwrap();
    }
    let _restore = RestoreCursor(previous);
    for (mid, action) in [(17, "down"), (19, "up")] {
        control.send(json!({"t":"input","mid":mid,"ev":[{"k":"touch","id":1,"action":action,"x":0.5,"y":0.5}]})).await;
        control.send(json!({"t":"ping","mid":mid+1,"ts":0})).await;
        assert_eq!(control.json().await["t"], "pong");
    }
    let mut actual = POINT::default();
    // SAFETY: the output point is writable and no other pointer position is modified here.
    unsafe {
        GetCursorPos(&raw mut actual).unwrap();
    }
    let expected_x = monitor.rect.left + (monitor.rect.right - monitor.rect.left) / 2;
    let expected_y = monitor.rect.top + (monitor.rect.bottom - monitor.rect.top) / 2;
    assert!(
        (actual.x - expected_x).abs() <= 4 && (actual.y - expected_y).abs() <= 4,
        "touch missed virtual-screen center: {},{}",
        actual.x,
        actual.y
    );
    println!("TLS_TOUCH_MAPPING=passed");
    for action in ["move", "up", "cancel"] {
        control
            .send(json!({"t":"input","ev":[{"k":"touch","id":0,"action":action,"x":0.5,"y":0.5}]}))
            .await;
        control.send(json!({"t":"ping","ts":0})).await;
        assert_eq!(
            control.json().await["t"],
            "pong",
            "trackpad/repeated release rejected"
        );
    }
    // SAFETY: this reads the button state after moving only within the owned test VDD window.
    assert!(unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(1) } >= 0);
    println!("TLS_TRACKPAD_AND_REPEATED_RELEASE=passed");
}

async fn wait_restored(before: &[andromon_display::MonitorDescriptor]) {
    tokio::time::timeout(Duration::from_secs(15), async {
        while before != andromon_display::enumerate_monitors().unwrap() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("original displays not restored");
}

async fn verify_reconnect(
    connector: &TlsConnector,
    address: SocketAddr,
    token: &str,
    trust: &Mutex<TrustStore>,
    runtime: &HostRuntime,
    before: &[andromon_display::MonitorDescriptor],
) {
    for attempt in 0..3 {
        let mut peer = Peer::connect(connector, address, Channel::Control).await;
        peer.send(json!({"t":"hello","proto":1,"client_id":"a1b2c3d4e5f60718"}))
            .await;
        assert_eq!(peer.json().await["paired"], true);
        peer.send(json!({"t":"auth","client_id":"a1b2c3d4e5f60718","token":token}))
            .await;
        let ready = peer.json().await;
        assert_eq!(ready["t"], "ready", "rapid reconnect {attempt}: {ready}");
        drop(peer);
        wait_restored(before).await;
    }
    println!("RAPID_RECONNECTS=3 passed");
    let mut control = Peer::connect(connector, address, Channel::Control).await;
    control
        .send(json!({"t":"hello","mid":1,"proto":1,"client_id":"a1b2c3d4e5f60718"}))
        .await;
    assert_eq!(control.json().await["paired"], true);
    control
        .send(json!({"t":"auth","mid":2,"client_id":"a1b2c3d4e5f60718","token":token}))
        .await;
    let reply = control.json().await;
    assert_eq!(reply["t"], "ready", "session readiness: {reply}");
    trust.lock().unwrap().revoke("a1b2c3d4e5f60718").unwrap();
    runtime.disconnect("a1b2c3d4e5f60718").unwrap();
    let mut byte = [0];
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), control.socket.read(&mut byte))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    drop(control);
    wait_restored(before).await;
    let mut control = Peer::connect(connector, address, Channel::Control).await;
    control.send(json!({"t":"hello","mid":1,"proto":1})).await;
    control.json().await;
    control
        .send(json!({"t":"auth","mid":2,"client_id":"a1b2c3d4e5f60718","token":token}))
        .await;
    assert_eq!(control.json().await["err"], "E_AUTH");
}
