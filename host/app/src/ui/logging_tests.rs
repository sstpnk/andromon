use super::*;
use andromon_net::SessionFactory;

#[test]
#[ignore = "temporarily activates available VDD targets and verifies live diagnostic preference propagation"]
fn diagnostic_logging_toggle_preserves_active_sessions() {
    let before = andromon_display::enumerate_monitors().unwrap();
    let directory =
        std::env::temp_dir().join(format!("andromon-log-native-{}", std::process::id()));
    let config = crate::config::HostConfig::load_or_create(&directory).unwrap();
    assert!(!config.diagnostic_logging);
    let path = directory.join("diagnostics.log");
    andromon_log::configure(path.clone(), false).unwrap();
    let runtime = Arc::new(HostRuntime::new(44778).unwrap());
    let state = UiState::default();
    state.configure(
        Arc::new(Mutex::new(TrustStore::load_or_create(&directory).unwrap())),
        runtime.clone(),
    );
    state.logging_preferences(directory.clone(), None);
    let a = runtime.start("logging-a").unwrap();
    let b = (runtime.capacity() > 1).then(|| runtime.start("logging-b").unwrap());
    let ids = (
        a.info().session_id,
        b.as_ref().map(|lease| lease.info().session_id),
    );
    assert!(
        !path.exists(),
        "disabled startup/capture created a diagnostic file"
    );
    state.toggle_logging().unwrap();
    assert!(andromon_log::enabled());
    assert!(
        crate::config::HostConfig::load_or_create(&directory)
            .unwrap()
            .diagnostic_logging
    );
    let text = std::fs::read_to_string(&path).unwrap();
    let pids: std::collections::BTreeSet<_> = text
        .lines()
        .filter_map(|line| line.split_ascii_whitespace().nth(1))
        .collect();
    assert_eq!(
        pids.len(),
        2,
        "both host and existing broker must enable logging"
    );
    state.toggle_logging().unwrap();
    let stopped = std::fs::read(&path).unwrap();
    assert!(!andromon_log::enabled());
    assert!(
        !crate::config::HostConfig::load_or_create(&directory)
            .unwrap()
            .diagnostic_logging
    );
    andromon_log::event!("SUPPRESSED after disable");
    assert_eq!(runtime.session_status().len(), 1 + usize::from(b.is_some()));
    assert_eq!(
        ids,
        (
            a.info().session_id,
            b.as_ref().map(|lease| lease.info().session_id)
        )
    );
    drop(a);
    drop(b);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        stopped,
        "disabled cleanup appended diagnostics"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while andromon_display::enumerate_monitors().unwrap() != before && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(andromon_display::enumerate_monitors().unwrap(), before);
    std::fs::remove_dir_all(directory).unwrap();
    println!("LIVE_LOGGING_DEFAULT_OFF_PERSIST_AND_BROKER=passed");
}
