//! Opt-in acceptance with the existing paired Android device and one native companion.
use super::*;
use std::{path::PathBuf, time::Instant};

const COMPANION: &str = "6666666666666666";
struct RevokeCompanion(Arc<Mutex<TrustStore>>);
impl Drop for RevokeCompanion {
    fn drop(&mut self) {
        if let Ok(mut trust) = self.0.lock()
            && let Err(error) = trust.revoke(COMPANION)
        {
            eprintln!("companion cleanup: {error}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires explicit live data directory, closed GUI host, scoped temporary firewall and an open paired tablet"]
#[allow(clippy::too_many_lines)]
async fn real_tablet_and_native_companion() {
    let data = PathBuf::from(
        std::env::var_os("ANDROMON_LIVE_DATA_DIR").expect("explicit live data directory required"),
    );
    for file in ["config.toml", "identity-p256.key", "trust.json"] {
        assert!(data.join(file).is_file());
    }
    let before = andromon_display::enumerate_monitors().unwrap();
    assert!(
        andromon_display::display_paths()
            .unwrap()
            .iter()
            .all(|p| !p.active
                || !andromon_display::is_managed_monitor(&p.target_device_path, &p.target_name))
    );
    let config = crate::config::HostConfig::load_or_create(&data).unwrap();
    let identity = HostIdentity::load_or_create(&data).unwrap();
    let tls = HostTls::from_identity(&identity, "192.168.42.2".parse().unwrap()).unwrap();
    let mut roots = RootCertStore::empty();
    roots.add(tls.certificate().clone()).unwrap();
    let connector = TlsConnector::from(Arc::new(
        ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ));
    let control_listener = TcpListener::bind(("0.0.0.0", config.control_port))
        .await
        .unwrap();
    let media_listener = TcpListener::bind(("0.0.0.0", config.media_port))
        .await
        .unwrap();
    let control_address = SocketAddr::from(([127, 0, 0, 1], config.control_port));
    let media_address = SocketAddr::from(([127, 0, 0, 1], config.media_port));
    let runtime = Arc::new(HostRuntime::new(config.media_port).unwrap());
    let trust = Arc::new(Mutex::new(TrustStore::load_or_create(&data).unwrap()));
    let _cleanup = RevokeCompanion(Arc::clone(&trust));
    // Remove only this test's stale entry if an earlier run was interrupted.
    trust.lock().unwrap().revoke(COMPANION).unwrap();
    let presenter = Arc::new(CodePresenter::default());
    let mut host = HostInfo::new(config.host_id, config.host_name, true)
        .with_trust_store(Arc::clone(&trust))
        .with_pairing_presenter(presenter.clone())
        .with_session_factory(runtime.clone());
    host.max_sessions = runtime.capacity();
    let server_tls = tls.clone();
    let media_runtime = Arc::clone(&runtime);
    let media_server =
        tokio::spawn(async move { media_runtime.serve_media(media_listener, &server_tls).await });
    let control_server =
        tokio::spawn(
            async move { andromon_net::serve_tls_forever(control_listener, host, &tls).await },
        );
    let deadline = Instant::now() + Duration::from_secs(45);
    let tablet = loop {
        if let Some((id, _, Some(_))) = runtime.session_status().into_iter().next() {
            break id;
        }
        assert!(Instant::now() < deadline, "paired tablet did not reconnect");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let target = andromon_display::display_paths()
        .unwrap()
        .into_iter()
        .find(|p| {
            p.active && andromon_display::is_managed_monitor(&p.target_device_path, &p.target_name)
        })
        .unwrap()
        .target_device_path;
    let mut companion = multiple::Client::connect(
        &connector,
        control_address,
        media_address,
        &presenter,
        COMPANION,
        None,
    )
    .await;
    companion.mode(1024, 768).await;
    let own = andromon_display::display_paths()
        .unwrap()
        .into_iter()
        .find(|p| {
            p.active
                && andromon_display::is_managed_monitor(&p.target_device_path, &p.target_name)
                && p.target_device_path != target
        })
        .unwrap()
        .target_device_path;
    let source = andromon_display::session_source_for(&own).unwrap();
    let pattern = crate::soak::Pattern::start_for(&source.device_name, 0x00e0_e0e0).unwrap();
    let tablet_source = andromon_display::session_source_for(&target).unwrap();
    let tablet_pattern =
        crate::soak::Pattern::start_for(&tablet_source.device_name, 0x0010_1010).unwrap();
    let initial = runtime.decoded_frames(&tablet).unwrap();
    let started = Instant::now();
    let mut frames = 0;
    let mut ping = Instant::now();
    while started.elapsed() < Duration::from_secs(12) {
        companion.sample().await;
        frames += 1;
        if ping.elapsed() > Duration::from_secs(1) {
            companion.ping().await;
            ping = Instant::now();
        }
    }
    let after = runtime
        .decoded_frames(&tablet)
        .expect("tablet disconnected while companion was active");
    println!("LIVE_TABLET_COUNTERS before={initial} after={after} companion={frames}");
    assert!(
        after > initial + 100,
        "real tablet stopped decoding during the second session"
    );
    assert!(frames > 100);
    companion.mode(800, 600).await;
    pattern
        .move_to_source(
            &andromon_display::session_source_for(&own)
                .unwrap()
                .device_name,
        )
        .unwrap();
    companion.sample().await;
    companion.ping().await;
    drop(pattern);
    companion.stop().await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(runtime.session_status().len(), 1);
    assert!(
        runtime.decoded_frames(&tablet).unwrap() > after,
        "tablet stopped after companion disconnect"
    );
    println!(
        "LIVE_TABLET_AND_COMPANION=passed tablet_decoded_delta={} companion_decoded={frames}",
        after - initial
    );
    drop(tablet_pattern);
    control_server.abort();
    media_server.abort();
    runtime.disconnect(&tablet).unwrap();
    super::wait_restored(&before).await;
}
