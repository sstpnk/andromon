//! Windows host entry point for LAN discovery and display sessions.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod adaptive;
mod apartment;
mod config;
mod driver_setup;
#[cfg(test)]
mod e2e;
mod health;
mod i18n;
mod instance;
mod runtime;
#[cfg(test)]
mod soak;
mod ui;
mod usb;
mod worker;

#[cfg(test)]
fn configure_test_encoder() {
    use andromon_encode::{EncoderPreference, set_preference};
    set_preference(match std::env::var("ANDROMON_TEST_ENCODER").as_deref() {
        Ok("hardware") => EncoderPreference::Hardware,
        Ok("software") => EncoderPreference::Software,
        Ok("auto") | Err(_) => EncoderPreference::Auto,
        Ok(value) => panic!("unknown test encoder: {value}"),
    });
}

use std::{
    env,
    net::IpAddr,
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, Mutex, atomic::AtomicBool},
    thread,
};

use andromon_discovery::{Advertisement, register_mdns, serve_on};
use andromon_display::{VddClient, enumerate_monitors};
use andromon_net::{HostInfo, PairingPresentation, PairingPresenter, bind, serve_tls_forever};
use andromon_security::HostTls;
use andromon_trust::{HostIdentity, TrustStore};
use config::{HostConfig, default_data_dir};
use runtime::HostRuntime;

#[tokio::main]
async fn main() -> ExitCode {
    if let Err(message) = run().await {
        andromon_log::event!("andromon-host: {message}");
        return ExitCode::from(2);
    }
    ExitCode::SUCCESS
}

#[allow(clippy::too_many_lines)]
async fn run() -> Result<(), String> {
    let mut arguments = env::args().skip(1);
    let command = arguments.next().unwrap_or_else(|| "ui".to_owned());
    if command == "--session-worker" {
        return worker::run().map_err(|error| error.to_string());
    }
    if command == "install-driver" {
        let approve_publisher = match arguments.next().as_deref() {
            None => false,
            Some("--approve-publisher-trust") => true,
            Some(_) => return Err("Unknown driver installation option".into()),
        };
        if arguments.next().is_some() {
            return Err("Unexpected driver installation argument".into());
        }
        return driver_setup::install(approve_publisher);
    }
    if matches!(command.as_str(), "configure-usb" | "reset-usb") {
        let result = arguments.next().ok_or("USB setup requires a result file")?;
        return usb::elevated(command == "reset-usb", std::path::Path::new(&result));
    }
    if command == "configure-network" {
        let result = arguments
            .next()
            .ok_or("Network setup requires a result file")?;
        return usb::elevated_network(std::path::Path::new(&result));
    }
    if command == "extract-driver" {
        let directory = arguments
            .next()
            .ok_or("extract-driver requires an output directory")?;
        return driver_setup::extract(std::path::Path::new(&directory))
            .map_err(|error| error.to_string());
    }
    let options = parse_options(arguments)?;
    let _instance = if matches!(command.as_str(), "ui" | "tray" | "serve") {
        match instance::Instance::claim().map_err(|error| error.to_string())? {
            Some(instance) => Some(instance),
            None if command == "serve" => return Err("Andromon Host is already running".into()),
            None => {
                instance::Instance::restore_existing();
                return Ok(());
            }
        }
    } else {
        None
    };
    let data_dir = match options.data_dir {
        Some(path) => path,
        None => default_data_dir().map_err(|error| error.to_string())?,
    };
    let host_config = HostConfig::load_or_create(&data_dir).map_err(|error| error.to_string())?;
    let logging_error = configure_logging(&data_dir, host_config.diagnostic_logging);
    i18n::initialize(&host_config.language);
    andromon_encode::set_preference(match host_config.encoder.as_str() {
        "hardware" => andromon_encode::EncoderPreference::Hardware,
        "software" => andromon_encode::EncoderPreference::Software,
        _ => andromon_encode::EncoderPreference::Auto,
    });
    let identity = HostIdentity::load_or_create(&data_dir).map_err(|error| error.to_string())?;
    let advertised_address = options
        .advertised_address
        .map_or_else(detect_advertised_address, Ok)?;

    match command.as_str() {
        "beacon" => run_beacon(&host_config, advertised_address, &identity.fingerprint()).await,
        "serve" | "ui" | "tray" => {
            let trust = TrustStore::load_or_create(&data_dir).map_err(|error| error.to_string())?;
            let tls = HostTls::from_identity(&identity, advertised_address)
                .map_err(|error| error.to_string())?;
            if command == "serve" {
                return run_host(
                    host_config,
                    advertised_address,
                    identity.fingerprint(),
                    Arc::new(Mutex::new(trust)),
                    tls,
                    Arc::new(ConsolePairingPresenter),
                    None,
                )
                .await;
            }
            driver_setup::ensure_available().await?;
            let state = Arc::new(ui::UiState::default());
            state.logging_preferences(data_dir.clone(), logging_error);
            state.preferences(&host_config);
            if command == "tray" {
                state.start_in_tray();
            }
            state.status(i18n::text("Запуск хоста…", "Starting host…"));
            let ui_state = Arc::clone(&state);
            let mut window = tokio::task::spawn_blocking(move || ui::run(ui_state));
            tokio::spawn(state.clone().monitor());
            let presenter: Arc<dyn PairingPresenter> = state.clone();
            let server = run_host(
                host_config,
                advertised_address,
                identity.fingerprint(),
                Arc::new(Mutex::new(trust)),
                tls,
                presenter,
                Some(Arc::clone(&state)),
            );
            tokio::select! {
                result = &mut window => result.map_err(|error| error.to_string())?.map_err(|error| error.to_string()),
                result = server => {
                    state.stopped();
                    if let Err(error) = &result { state.status(format!("{}: {error}", i18n::text("Ошибка запуска", "Startup failed"))); }
                    else { state.status(i18n::text("Хост остановлен. Закройте окно.", "Host stopped. Close the window.")); }
                    window.await.map_err(|error| error.to_string())?.map_err(|error| error.to_string())?;
                    result
                }
            }
        }
        "diagnose" => run_diagnostics().await,
        _ => Err(usage()),
    }
}

fn configure_logging(directory: &std::path::Path, enabled: bool) -> Option<String> {
    andromon_log::configure(directory.join("diagnostics.log"), enabled)
        .err()
        .map(|error| error.to_string())
}

async fn run_diagnostics() -> Result<(), String> {
    let vdd_available = VddClient::default().is_available().await;
    println!("vdd_available={vdd_available}");
    for monitor in enumerate_monitors().map_err(|error| error.to_string())? {
        println!(
            "monitor device={} rect={},{},{},{} primary={}",
            monitor.device_name,
            monitor.rect.left,
            monitor.rect.top,
            monitor.rect.right,
            monitor.rect.bottom,
            monitor.primary
        );
    }
    Ok(())
}

async fn run_beacon(
    config: &HostConfig,
    advertised_address: IpAddr,
    fingerprint: &str,
) -> Result<(), String> {
    let vdisplay_available = VddClient::default().is_available().await;
    let advertisement = advertisement(config, advertised_address, fingerprint, vdisplay_available)?;
    println!(
        "andromon discovery beacon active on UDP {}; press Ctrl+C to stop",
        config.discovery_port
    );
    serve_on(
        &advertisement,
        config.discovery_port,
        &AtomicBool::new(false),
    )
    .map_err(|error| error.to_string())
}

async fn run_host(
    config: HostConfig,
    advertised_address: IpAddr,
    fingerprint: String,
    trust: Arc<Mutex<TrustStore>>,
    tls: HostTls,
    presenter: Arc<dyn PairingPresenter>,
    ui: Option<Arc<ui::UiState>>,
) -> Result<(), String> {
    let vdisplay_available = VddClient::default().is_available().await;
    let advertisement = advertisement(
        &config,
        advertised_address,
        &fingerprint,
        vdisplay_available,
    )?;
    let address = format!("0.0.0.0:{}", config.control_port)
        .parse()
        .map_err(|error| format!("invalid control address: {error}"))?;
    let listener = bind(address).await.map_err(|error| error.to_string())?;
    let media_address = format!("0.0.0.0:{}", config.media_port)
        .parse()
        .map_err(|error| format!("invalid media address: {error}"))?;
    let media_listener = bind(media_address)
        .await
        .map_err(|error| error.to_string())?;
    let discovery_advertisement = advertisement.clone();
    let discovery_port = config.discovery_port;
    let discovery_ui = ui.clone();
    thread::spawn(move || {
        let shutdown = AtomicBool::new(false);
        if let Err(error) = andromon_discovery::serve_on_with_status(
            &discovery_advertisement,
            discovery_port,
            &shutdown,
            |ready| {
                if let Some(ui) = &discovery_ui {
                    ui.discovery_status(ready);
                }
            },
        ) {
            andromon_log::event!("andromon-host discovery: {error}");
        }
    });

    // mDNS is the primary discovery path. A blocked UDP 5353 port must not
    // prevent startup: the documented UDP beacon remains the LAN fallback.
    let _mdns = match register_mdns(&advertisement) {
        Ok(registration) => Some(registration),
        Err(error) => {
            andromon_log::event!("andromon-host mDNS unavailable; using UDP fallback: {error}");
            None
        }
    };

    let runtime = Arc::new(HostRuntime::with_limit(
        config.media_port,
        config.max_sessions,
    )?);
    runtime.reconcile_displays()?;
    let maintenance = Arc::downgrade(&runtime);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let Some(runtime) = maintenance.upgrade() else {
                break;
            };
            if let Ok(Err(error)) =
                tokio::task::spawn_blocking(move || runtime.reconcile_displays()).await
            {
                andromon_log::event!("andromon VDD maintenance: {error}");
            }
        }
    });
    let media_runtime = Arc::clone(&runtime);
    let media_tls = tls.clone();
    let media_ui = ui.clone();
    tokio::spawn(async move {
        if let Err(error) = media_runtime.serve_media(media_listener, &media_tls).await {
            andromon_log::event!("andromon-host media listener: {error}");
            if let Some(ui) = media_ui {
                ui.media_stopped(&error.to_string());
            }
        }
    });
    andromon_log::event!(
        "andromon host active: UDP discovery {}, TCP control {}; press Ctrl+C to stop",
        config.discovery_port,
        config.control_port
    );
    if let Some(ui) = ui {
        ui.configure(Arc::clone(&trust), Arc::clone(&runtime));
        ui.listeners_ready();
        ui.wifi_address(advertised_address);
        ui.status("");
    }
    let capacity = runtime.capacity();
    let mut host = HostInfo::new(config.host_id, config.host_name, vdisplay_available)
        .with_trust_store(trust)
        .with_pairing_presenter(presenter)
        .with_session_factory(runtime);
    host.max_sessions = capacity;
    tokio::select! {
        result = serve_tls_forever(listener, host, &tls) => result.map_err(|error| error.to_string()),
        result = tokio::signal::ctrl_c() => result.map_err(|error| error.to_string()),
    }
}

/// Local pairing presentation for the console mode.
///
/// The code is emitted only to the interactive host console, never to the
/// discovery beacon or TCP control channel.
struct ConsolePairingPresenter;

impl PairingPresenter for ConsolePairingPresenter {
    fn present(&self, request: &PairingPresentation) {
        println!(
            "pairing request from {} ({}): enter code {} on the client within {} seconds",
            request.device_name, request.client_id, request.code, request.ttl_seconds
        );
    }
}

fn parse_options(mut arguments: impl Iterator<Item = String>) -> Result<LaunchOptions, String> {
    let mut data_dir = None;
    let mut advertised_address = None;

    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--data-dir" => data_dir = Some(PathBuf::from(arguments.next().ok_or_else(usage)?)),
            "--ip" => {
                let value = arguments.next().ok_or_else(usage)?;
                advertised_address = Some(
                    value
                        .parse::<IpAddr>()
                        .map_err(|_| "--ip must be an IP address")?,
                );
            }
            _ => return Err(usage()),
        }
    }

    Ok(LaunchOptions {
        data_dir,
        advertised_address,
    })
}

struct LaunchOptions {
    data_dir: Option<PathBuf>,
    advertised_address: Option<IpAddr>,
}

fn advertisement(
    config: &HostConfig,
    advertised_address: IpAddr,
    fingerprint: &str,
    vdisplay_available: bool,
) -> Result<Advertisement, String> {
    Advertisement::new(
        config.host_id.clone(),
        config.host_name.clone(),
        config.control_port,
        config.media_port,
        fingerprint.to_owned(),
        vdisplay_available,
        advertised_address,
    )
    .map_err(|error| error.to_string())
}

fn detect_advertised_address() -> Result<IpAddr, String> {
    let (usb, lan) = health::addresses().map_err(|error| error.to_string())?;
    // VPN default routes must not choose the address shown to a local tablet.
    // Keep the host running even before a LAN/USB adapter appears.
    Ok(lan
        .first()
        .or_else(|| usb.first())
        .copied()
        .unwrap_or(std::net::Ipv4Addr::LOCALHOST)
        .into())
}

fn usage() -> String {
    "usage: andromon-host [ui|tray|serve|beacon|diagnose] [--data-dir <path>] [--ip <LAN-IP>]"
        .to_owned()
}
