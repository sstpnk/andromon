//! UDP discovery fallback for an andromon host.
//!
//! The service broadcasts a compact `ANDROMON/1` record and answers the
//! matching probe. It intentionally has no async-runtime dependency: the
//! host can run it on a dedicated worker while mDNS is added alongside it.

use std::{
    collections::HashMap,
    fmt, io,
    net::{IpAddr, SocketAddr, UdpSocket},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use mdns_sd::{ServiceDaemon, ServiceInfo};

/// UDP port shared by the discovery beacon and probe.
pub const DISCOVERY_PORT: u16 = 44_780;
/// Interval between broadcast advertisements.
pub const BEACON_INTERVAL: Duration = Duration::from_secs(2);
const PROBE: &[u8] = b"ANDROMON/1?";
const PREFIX: &str = "ANDROMON/1 ";
/// DNS-SD service type advertised by an andromon host.
pub const MDNS_SERVICE_TYPE: &str = "_andromon._tcp.local.";

/// Public information about a host announced over the untrusted LAN beacon.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Advertisement {
    /// Stable eight-hex-character host identifier.
    pub host_id: String,
    /// Human-readable host name.
    pub host_name: String,
    /// Control-channel TCP port.
    pub control_port: u16,
    /// Media-channel TCP port.
    pub media_port: u16,
    /// First four bytes of the host key fingerprint, represented as eight hex characters.
    pub fingerprint: String,
    /// Whether the virtual-display driver is currently usable.
    pub virtual_display_available: bool,
    /// Address reachable by the client on the announcing network.
    pub host_ip: IpAddr,
}

impl Advertisement {
    /// Creates a validated advertisement.
    ///
    /// # Errors
    ///
    /// Returns [`DiscoveryError::InvalidIdentifier`] if `host_id` or
    /// `fingerprint` is not exactly eight ASCII hexadecimal characters.
    pub fn new(
        host_id: String,
        host_name: String,
        control_port: u16,
        media_port: u16,
        fingerprint: String,
        virtual_display_available: bool,
        advertised_ip: IpAddr,
    ) -> Result<Self, DiscoveryError> {
        validate_identifier("host id", &host_id)?;
        validate_identifier("fingerprint", &fingerprint)?;
        if control_port == 0 || media_port == 0 {
            return Err(DiscoveryError::ZeroPort);
        }

        Ok(Self {
            host_id,
            host_name,
            control_port,
            media_port,
            fingerprint,
            virtual_display_available,
            host_ip: advertised_ip,
        })
    }

    /// Encodes this record as the protocol's UDP beacon datagram.
    #[must_use]
    pub fn to_beacon(&self) -> Vec<u8> {
        format!(
            "{PREFIX}{{\"v\":1,\"id\":\"{}\",\"name\":\"{}\",\"cport\":{},\"mport\":{},\"fp\":\"{}\",\"drv\":{},\"ip\":\"{}\"}}",
            self.host_id,
            percent_encode(&self.host_name),
            self.control_port,
            self.media_port,
            self.fingerprint,
            u8::from(self.virtual_display_available),
            self.host_ip,
        )
        .into_bytes()
    }
}

/// Live mDNS registration owned by the host process.
///
/// Dropping this value shuts down the daemon. Call [`Self::unregister`] for a
/// deliberate goodbye packet while the process is still running.
pub struct MdnsRegistration {
    daemon: ServiceDaemon,
    fullname: String,
}

impl MdnsRegistration {
    /// Sends a DNS-SD goodbye for the registered service and stops its worker.
    ///
    /// # Errors
    ///
    /// Returns an error if the mDNS daemon rejects the unregister or shutdown
    /// request.
    pub fn unregister(self) -> Result<(), MdnsError> {
        self.daemon
            .unregister(&self.fullname)
            .map_err(MdnsError::Daemon)?;
        // `self` is then dropped, which sends the daemon shutdown request.
        Ok(())
    }
}

impl Drop for MdnsRegistration {
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}

/// Registers an andromon host over DNS-SD without requiring Bonjour.
///
/// # Errors
///
/// Returns an error if the local mDNS daemon cannot start, service metadata is
/// invalid, or registration fails (for example, UDP 5353 is unavailable).
pub fn register_mdns(advertisement: &Advertisement) -> Result<MdnsRegistration, MdnsError> {
    let daemon = ServiceDaemon::new().map_err(MdnsError::Daemon)?;
    let instance_name = format!("andromon-{}", advertisement.host_id);
    let host_name = format!("andromon-{}.local.", advertisement.host_id);
    let mut properties = HashMap::new();
    properties.insert("ver".to_owned(), "1".to_owned());
    properties.insert("id".to_owned(), advertisement.host_id.clone());
    properties.insert("name".to_owned(), advertisement.host_name.clone());
    properties.insert("fp".to_owned(), advertisement.fingerprint.clone());
    properties.insert("mport".to_owned(), advertisement.media_port.to_string());
    properties.insert(
        "drv".to_owned(),
        u8::from(advertisement.virtual_display_available).to_string(),
    );
    let service = ServiceInfo::new(
        MDNS_SERVICE_TYPE,
        &instance_name,
        &host_name,
        advertisement.host_ip,
        advertisement.control_port,
        properties,
    )
    .map_err(MdnsError::Service)?;
    let fullname = service.get_fullname().to_owned();
    daemon.register(service).map_err(MdnsError::Daemon)?;
    Ok(MdnsRegistration { daemon, fullname })
}

/// Runs the UDP beacon and probe responder until `shutdown` becomes `true`.
///
/// Broadcast failures are intentionally non-fatal: the same socket must keep
/// accepting a unicast probe in LANs that filter broadcast traffic.
///
/// # Errors
///
/// Returns an I/O error if the discovery port cannot be bound, configured, or
/// used to receive a datagram.
pub fn serve(advertisement: &Advertisement, shutdown: &AtomicBool) -> io::Result<()> {
    serve_on(advertisement, DISCOVERY_PORT, shutdown)
}

/// Runs the UDP beacon on an explicitly configured port.
///
/// # Errors
///
/// Returns an I/O error if the configured port cannot be bound, configured or
/// used to receive a datagram.
pub fn serve_on(
    advertisement: &Advertisement,
    discovery_port: u16,
    shutdown: &AtomicBool,
) -> io::Result<()> {
    let socket = UdpSocket::bind(("0.0.0.0", discovery_port))?;
    serve_socket(advertisement, &socket, shutdown)
}

/// Runs discovery and reports the actual bound socket lifetime.
///
/// # Errors
/// Returns the same socket errors as [`serve_on`].
pub fn serve_on_with_status(
    advertisement: &Advertisement,
    discovery_port: u16,
    shutdown: &AtomicBool,
    status: impl Fn(bool),
) -> io::Result<()> {
    let socket = UdpSocket::bind(("0.0.0.0", discovery_port))?;
    status(true);
    let result = serve_socket(advertisement, &socket, shutdown);
    status(false);
    result
}

fn serve_socket(
    advertisement: &Advertisement,
    socket: &UdpSocket,
    shutdown: &AtomicBool,
) -> io::Result<()> {
    let discovery_port = socket.local_addr()?.port();
    socket.set_broadcast(true)?;
    socket.set_read_timeout(Some(Duration::from_millis(200)))?;

    let beacon = advertisement.to_beacon();
    let broadcast: SocketAddr = ([255, 255, 255, 255], discovery_port).into();
    let mut next_beacon = Instant::now();
    let mut buffer = [0_u8; 512];

    while !shutdown.load(Ordering::Relaxed) {
        if Instant::now() >= next_beacon {
            let _ = socket.send_to(&beacon, broadcast);
            next_beacon = Instant::now() + BEACON_INTERVAL;
        }

        match socket.recv_from(&mut buffer) {
            Ok((length, peer)) if is_probe(&buffer[..length]) => {
                socket.send_to(&beacon, peer)?;
            }
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(error) => return Err(error),
        }
    }

    Ok(())
}

/// Returns whether bytes are exactly a discovery probe.
#[must_use]
pub fn is_probe(bytes: &[u8]) -> bool {
    bytes == PROBE
}

/// Errors from validating data that is announced to untrusted LAN peers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DiscoveryError {
    /// A fixed-width hexadecimal value was malformed.
    InvalidIdentifier { field: &'static str },
    /// TCP port zero cannot be advertised.
    ZeroPort,
}

impl fmt::Display for DiscoveryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentifier { field } => {
                write!(
                    formatter,
                    "{field} must be eight ASCII hexadecimal characters"
                )
            }
            Self::ZeroPort => formatter.write_str("advertised ports must be nonzero"),
        }
    }
}

impl std::error::Error for DiscoveryError {}

/// Errors from the optional primary DNS-SD discovery path.
#[derive(Debug)]
pub enum MdnsError {
    Daemon(mdns_sd::Error),
    Service(mdns_sd::Error),
}

impl fmt::Display for MdnsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Daemon(error) => write!(formatter, "mDNS daemon error: {error}"),
            Self::Service(error) => write!(formatter, "mDNS service error: {error}"),
        }
    }
}

impl std::error::Error for MdnsError {}

fn validate_identifier(field: &'static str, value: &str) -> Result<(), DiscoveryError> {
    if value.len() == 8 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(DiscoveryError::InvalidIdentifier { field })
    }
}

fn percent_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::{IpAddr, Ipv4Addr, UdpSocket},
        sync::Arc,
        thread,
    };

    fn advertisement() -> Advertisement {
        Advertisement::new(
            "a1b2c3d4".to_owned(),
            "DESKTOP 7F2A".to_owned(),
            44_777,
            44_778,
            "0f1e2d3c".to_owned(),
            true,
            IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)),
        )
        .expect("test advertisement is valid")
    }

    #[test]
    fn beacon_matches_the_documented_wire_shape() {
        assert_eq!(
            String::from_utf8(advertisement().to_beacon()).expect("beacon is UTF-8"),
            "ANDROMON/1 {\"v\":1,\"id\":\"a1b2c3d4\",\"name\":\"DESKTOP%207F2A\",\"cport\":44777,\"mport\":44778,\"fp\":\"0f1e2d3c\",\"drv\":1,\"ip\":\"192.168.1.10\"}"
        );
    }

    #[test]
    fn only_the_exact_probe_triggers_a_response() {
        assert!(is_probe(PROBE));
        assert!(!is_probe(b"ANDROMON/1?\n"));
        assert!(!is_probe(b"ANDROMON/2?"));
    }

    #[test]
    fn identifiers_and_ports_are_checked_before_advertising() {
        assert!(matches!(
            Advertisement::new(
                "not-hex".to_owned(),
                "host".to_owned(),
                44_777,
                44_778,
                "0f1e2d3c".to_owned(),
                true,
                IpAddr::V4(Ipv4Addr::LOCALHOST),
            ),
            Err(DiscoveryError::InvalidIdentifier { field: "host id" })
        ));
        assert!(matches!(
            Advertisement::new(
                "a1b2c3d4".to_owned(),
                "host".to_owned(),
                0,
                44_778,
                "0f1e2d3c".to_owned(),
                true,
                IpAddr::V4(Ipv4Addr::LOCALHOST),
            ),
            Err(DiscoveryError::ZeroPort)
        ));
    }

    #[test]
    fn service_answers_a_loopback_probe() {
        let shutdown = Arc::new(AtomicBool::new(false));
        let server_shutdown = Arc::clone(&shutdown);
        let server_advertisement = Advertisement::new(
            "a1b2c3d4".to_owned(),
            "loopback".to_owned(),
            44_777,
            44_778,
            "0f1e2d3c".to_owned(),
            false,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        )
        .expect("test advertisement is valid");
        let expected = server_advertisement.to_beacon();
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("binds test server");
        let server_address = socket.local_addr().unwrap();
        let server =
            thread::spawn(move || serve_socket(&server_advertisement, &socket, &server_shutdown));

        let client = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("binds test client");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("sets read timeout");
        let mut received = [0_u8; 512];
        let mut received_len = None;
        for _ in 0..10 {
            client
                .send_to(PROBE, server_address)
                .expect("sends discovery probe");
            match client.recv(&mut received) {
                Ok(length) => {
                    received_len = Some(length);
                    break;
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::ConnectionReset | io::ErrorKind::TimedOut
                    ) =>
                {
                    thread::sleep(Duration::from_millis(50));
                }
                Err(error) => panic!("receives unicast beacon: {error}"),
            }
        }
        shutdown.store(true, Ordering::Relaxed);
        server
            .join()
            .expect("discovery thread does not panic")
            .expect("discovery thread exits cleanly");

        let received_len = received_len.expect("receives unicast beacon");
        assert_eq!(&received[..received_len], expected);
    }
}
