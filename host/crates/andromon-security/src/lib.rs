//! TLS configuration bound to the host's persistent identity.

use std::{error::Error, fmt, net::IpAddr, sync::Arc};

use andromon_trust::HostIdentity;
use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256};
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
};
use tokio_rustls::TlsAcceptor;

/// A TLS server certificate signed by the persisted ECDSA P-256 host identity.
#[derive(Clone)]
pub struct HostTls {
    certificate: CertificateDer<'static>,
    config: Arc<ServerConfig>,
}

impl HostTls {
    /// Generates a self-signed certificate for the configured LAN address.
    ///
    /// Clients must pin and verify the host public key; the certificate is not
    /// issued by a public CA and its bytes can change when the host restarts.
    ///
    /// # Errors
    ///
    /// Returns an error if key conversion, certificate creation or TLS setup fails.
    pub fn from_identity(identity: &HostIdentity, address: IpAddr) -> Result<Self, TlsError> {
        let pkcs8 = PrivatePkcs8KeyDer::from(identity.private_key_pkcs8());
        let key = KeyPair::from_pkcs8_der_and_sign_algo(&pkcs8, &PKCS_ECDSA_P256_SHA256)
            .map_err(|error| TlsError(error.to_string()))?;
        let params = CertificateParams::new(vec![address.to_string(), "localhost".to_owned()])
            .map_err(|error| TlsError(error.to_string()))?;
        let certificate = params
            .self_signed(&key)
            .map_err(|error| TlsError(error.to_string()))?
            .der()
            .clone();
        let config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![certificate.clone()], PrivateKeyDer::Pkcs8(pkcs8))
            .map_err(|error| TlsError(error.to_string()))?;
        Ok(Self {
            certificate,
            config: Arc::new(config),
        })
    }

    /// Returns the public certificate for client onboarding or diagnostics.
    #[must_use]
    pub fn certificate(&self) -> &CertificateDer<'static> {
        &self.certificate
    }

    /// Creates an asynchronous TLS acceptor for control and media sockets.
    #[must_use]
    pub fn acceptor(&self) -> TlsAcceptor {
        TlsAcceptor::from(Arc::clone(&self.config))
    }
}

/// TLS identity or server-configuration failure.
#[derive(Debug)]
pub struct TlsError(String);

impl fmt::Display for TlsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}
impl Error for TlsError {}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
    use std::{fs, path::PathBuf, process};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };
    use tokio_rustls::TlsConnector;

    #[tokio::test]
    async fn tls_handshake_uses_the_host_certificate() {
        let dir = PathBuf::from("target").join(format!("andromon-tls-test-{}", process::id()));
        let identity = HostIdentity::load_or_create(&dir).expect("host identity");
        let host =
            HostTls::from_identity(&identity, "127.0.0.1".parse().unwrap()).expect("TLS config");
        let mut roots = RootCertStore::empty();
        roots
            .add(host.certificate().clone())
            .expect("trust test certificate");
        let client_config =
            ClientConfig::builder_with_protocol_versions(&[&rustls::version::TLS12])
                .with_root_certificates(roots)
                .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(client_config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let acceptor = host.acceptor();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = acceptor.accept(socket).await.expect("TLS server handshake");
            socket.write_all(b"ok").await.unwrap();
        });
        let socket = TcpStream::connect(address).await.unwrap();
        let name = ServerName::try_from("localhost").unwrap().to_owned();
        let mut socket = connector
            .connect(name, socket)
            .await
            .expect("TLS client handshake");
        let mut response = [0; 2];
        socket.read_exact(&mut response).await.unwrap();
        assert_eq!(&response, b"ok");
        server.await.unwrap();
        fs::remove_dir_all(dir).expect("remove test identity");
    }
}
