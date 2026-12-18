//! Persistent cryptographic identity for an andromon host.

use std::{
    collections::BTreeMap,
    fmt, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rand_core::OsRng;
use rand_core::RngCore;
use rcgen::{KeyPair, PKCS_ECDSA_P256_SHA256, PublicKeyData};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const IDENTITY_FILE: &str = "identity-p256.key";
const TRUST_FILE: &str = "trust.json";
const SECRET_KEY_LENGTH: usize = 32;
const PAIRING_TTL: Duration = Duration::from_secs(120);
const PAIRING_LOCKOUT: Duration = Duration::from_secs(60);
const MAX_PAIRING_FAILURES: u8 = 5;
const MAX_AUTH_FAILURES: u8 = 3;

/// A persistent ECDSA P-256 key, usable by TLS 1.2 clients on Android 6.0+.
pub struct HostIdentity {
    signing_key: KeyPair,
}

impl HostIdentity {
    /// Loads the existing host identity or atomically creates it on first run.
    ///
    /// # Errors
    ///
    /// Returns an error if the data directory cannot be accessed, the key file
    /// is malformed or the new key cannot be safely persisted.
    pub fn load_or_create(data_dir: &Path) -> Result<Self, IdentityError> {
        fs::create_dir_all(data_dir).map_err(IdentityError::Io)?;
        let identity_path = data_dir.join(IDENTITY_FILE);
        match fs::read(&identity_path) {
            Ok(bytes) => Self::from_secret_bytes(&bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let identity = Self::generate()?;
                match write_new(&identity_path, &identity.secret_bytes()) {
                    Ok(()) => Ok(identity),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        let bytes = fs::read(identity_path).map_err(IdentityError::Io)?;
                        Self::from_secret_bytes(&bytes)
                    }
                    Err(error) => Err(IdentityError::Io(error)),
                }
            }
            Err(error) => Err(IdentityError::Io(error)),
        }
    }

    /// Returns the first four bytes of SHA-256(public key), as eight lowercase hex characters.
    #[must_use]
    pub fn fingerprint(&self) -> String {
        let digest = Sha256::digest(self.public_key_bytes());
        hex_encode(&digest[..4])
    }

    /// Returns the complete `SubjectPublicKeyInfo` DER pinned by clients.
    #[must_use]
    pub fn public_key_bytes(&self) -> Vec<u8> {
        self.signing_key.subject_public_key_info()
    }

    /// Returns the private ECDSA key in PKCS#8 DER format for TLS setup.
    ///
    /// The returned bytes contain secret key material and must not be logged
    /// or persisted separately from the host identity.
    #[must_use]
    pub fn private_key_pkcs8(&self) -> Vec<u8> {
        self.signing_key.serialize_der()
    }

    fn generate() -> Result<Self, IdentityError> {
        let signing_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|error| IdentityError::InvalidKey(error.to_string()))?;
        Ok(Self { signing_key })
    }

    fn from_secret_bytes(bytes: &[u8]) -> Result<Self, IdentityError> {
        let signing_key = KeyPair::try_from(bytes)
            .map_err(|error| IdentityError::InvalidKey(error.to_string()))?;
        if signing_key.algorithm() != &PKCS_ECDSA_P256_SHA256 {
            return Err(IdentityError::InvalidKey("expected ECDSA P-256".into()));
        }
        Ok(Self { signing_key })
    }

    fn secret_bytes(&self) -> Vec<u8> {
        self.signing_key.serialize_der()
    }
}

/// Errors from loading or creating the local host identity.
#[derive(Debug)]
pub enum IdentityError {
    /// Filesystem access failed.
    Io(io::Error),
    /// The persisted key is malformed or has an unsupported algorithm.
    InvalidKey(String),
}

impl fmt::Display for IdentityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "identity I/O error: {error}"),
            Self::InvalidKey(error) => write!(formatter, "invalid {IDENTITY_FILE}: {error}"),
        }
    }
}

impl std::error::Error for IdentityError {}

/// Persistent, host-side record of clients that have completed pairing.
///
/// The store never writes a bearer token to disk. `trust.json` contains only
/// its SHA-256 digest, so copying the file cannot authenticate a client.
pub struct TrustStore {
    path: PathBuf,
    clients: BTreeMap<String, TrustedClient>,
    pending: Option<PendingPairing>,
    auth_failures: BTreeMap<String, FailureCounter>,
}

impl TrustStore {
    /// Loads existing trusted clients or creates an empty trust store.
    ///
    /// # Errors
    ///
    /// Returns an error when the directory cannot be accessed or an existing
    /// `trust.json` is invalid.
    pub fn load_or_create(data_dir: &Path) -> Result<Self, TrustError> {
        fs::create_dir_all(data_dir).map_err(TrustError::Io)?;
        let path = data_dir.join(TRUST_FILE);
        let clients = match fs::read(&path) {
            Ok(bytes) => {
                let file: TrustFile =
                    serde_json::from_slice(&bytes).map_err(TrustError::InvalidFile)?;
                if file.version != 1 {
                    return Err(TrustError::UnsupportedVersion(file.version));
                }
                file.clients
                    .into_iter()
                    .map(|client| {
                        validate_client_id(&client.client_id)?;
                        validate_device_name(&client.name)?;
                        validate_token_hash(&client.token_hash)?;
                        Ok((client.client_id.clone(), client))
                    })
                    .collect::<Result<BTreeMap<_, _>, TrustError>>()?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => return Err(TrustError::Io(error)),
        };

        Ok(Self {
            path,
            clients,
            pending: None,
            auth_failures: BTreeMap::new(),
        })
    }

    /// Starts a new pairing ceremony, replacing an unfinished previous one.
    ///
    /// The caller must present `PairingChallenge::code` locally to the human;
    /// it must never be sent over the control connection.
    ///
    /// # Errors
    ///
    /// Returns an error for malformed client data or while the previous
    /// challenge is in its lockout interval.
    pub fn start_pairing(
        &mut self,
        client_id: String,
        device_name: String,
        now: SystemTime,
    ) -> Result<PairingChallenge, PairingError> {
        validate_client_id(&client_id).map_err(PairingError::InvalidRequest)?;
        validate_device_name(&device_name).map_err(PairingError::InvalidRequest)?;
        if let Some(pending) = &self.pending {
            if let Some(remaining) = pending.lockout_remaining(now) {
                return Err(PairingError::Locked(remaining));
            }
            if now < pending.expires_at {
                return Err(PairingError::Busy);
            }
        }

        let code = generate_pairing_code();
        let binding = OsRng.next_u64();
        self.pending = Some(PendingPairing {
            client_id,
            device_name,
            code: code.clone(),
            binding,
            expires_at: now + PAIRING_TTL,
            failures: 0,
            locked_until: None,
        });
        Ok(PairingChallenge {
            code,
            ttl: PAIRING_TTL,
            binding,
        })
    }

    /// Confirms the outstanding pairing code and persists a newly minted token hash.
    ///
    /// # Errors
    ///
    /// Returns an error for a missing, expired, incorrect or locked challenge,
    /// or if the updated trust store cannot be written.
    pub fn confirm_pairing(
        &mut self,
        code: &str,
        binding: u64,
        now: SystemTime,
    ) -> Result<PairingGrant, PairingError> {
        let pending = self
            .pending
            .as_mut()
            .ok_or(PairingError::NoPendingRequest)?;
        if pending.binding != binding {
            return Err(PairingError::NoPendingRequest);
        }
        if let Some(remaining) = pending.lockout_remaining(now) {
            return Err(PairingError::Locked(remaining));
        }
        if now >= pending.expires_at {
            self.pending = None;
            return Err(PairingError::Expired);
        }
        if !constant_time_equal(code.as_bytes(), pending.code.as_bytes()) {
            pending.failures = pending.failures.saturating_add(1);
            if pending.failures >= MAX_PAIRING_FAILURES {
                pending.locked_until = Some(now + PAIRING_LOCKOUT);
                return Err(PairingError::Locked(PAIRING_LOCKOUT));
            }
            return Err(PairingError::IncorrectCode);
        }

        let client_id = pending.client_id.clone();
        let device_name = pending.device_name.clone();
        let token = random_token();
        let record = TrustedClient {
            client_id: client_id.clone(),
            name: device_name,
            token_hash: hex_encode(&Sha256::digest(token.as_bytes())),
            created_at: unix_timestamp(now),
        };
        let mut clients = self.clients.clone();
        clients.insert(client_id.clone(), record);
        self.persist_clients(&clients)
            .map_err(PairingError::Store)?;
        self.clients = clients;
        self.pending = None;
        Ok(PairingGrant { client_id, token })
    }

    /// Authenticates a paired client using a token supplied over the control channel.
    pub fn authenticate(&mut self, client_id: &str, token: &str, now: SystemTime) -> AuthResult {
        if !is_client_id(client_id) || !is_token(token) {
            return AuthResult::Denied;
        }
        if let Some(counter) = self.auth_failures.get(client_id)
            && let Some(remaining) = counter.lockout_remaining(now)
        {
            return AuthResult::Locked(remaining);
        }

        let candidate = hex_encode(&Sha256::digest(token.as_bytes()));
        let accepted = self.clients.get(client_id).is_some_and(|client| {
            constant_time_equal(candidate.as_bytes(), client.token_hash.as_bytes())
        });
        if accepted {
            self.auth_failures.remove(client_id);
            AuthResult::Accepted
        } else {
            let counter = self.auth_failures.entry(client_id.to_owned()).or_default();
            counter.failures = counter.failures.saturating_add(1);
            if counter.failures >= MAX_AUTH_FAILURES {
                counter.failures = 0;
                counter.locked_until = Some(now + PAIRING_LOCKOUT);
                AuthResult::Locked(PAIRING_LOCKOUT)
            } else {
                AuthResult::Denied
            }
        }
    }

    /// Returns whether this client has a persisted trust record.
    #[must_use]
    pub fn is_paired(&self, client_id: &str) -> bool {
        self.clients.contains_key(client_id)
    }

    /// Returns device names and identifiers, without token hashes.
    #[must_use]
    pub fn devices(&self) -> Vec<TrustedDevice> {
        self.clients
            .values()
            .map(|client| TrustedDevice {
                client_id: client.client_id.clone(),
                name: client.name.clone(),
                created_at: client.created_at,
            })
            .collect()
    }

    /// Removes a device's persisted token and cancels its pending pairing, if any.
    ///
    /// # Errors
    /// Returns an error when the identifier is invalid or the new store cannot be saved.
    pub fn revoke(&mut self, client_id: &str) -> Result<bool, TrustError> {
        validate_client_id(client_id)?;
        let mut clients = self.clients.clone();
        if clients.remove(client_id).is_none() {
            return Ok(false);
        }
        self.persist_clients(&clients)?;
        self.clients = clients;
        self.auth_failures.remove(client_id);
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.client_id == client_id)
        {
            self.pending = None;
        }
        Ok(true)
    }

    fn persist_clients(&self, clients: &BTreeMap<String, TrustedClient>) -> Result<(), TrustError> {
        let file = TrustFile {
            version: 1,
            clients: clients.values().cloned().collect(),
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(TrustError::Serialize)?;
        let temporary = self.path.with_extension("json.new");
        let mut output = fs::File::create(&temporary).map_err(TrustError::Io)?;
        output.write_all(&bytes).map_err(TrustError::Io)?;
        output.sync_all().map_err(TrustError::Io)?;
        drop(output);
        fs::rename(&temporary, &self.path).map_err(TrustError::Io)
    }
}

/// Local device-management data. Secrets and token hashes are intentionally excluded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrustedDevice {
    pub client_id: String,
    pub name: String,
    pub created_at: u64,
}

/// Code and lifetime that the host must display locally during pairing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PairingChallenge {
    /// A six decimal digit code; never serialize it into a network response.
    pub code: String,
    /// The duration for which the code may be confirmed.
    pub ttl: Duration,
    /// Opaque local binding between the request and its control connection.
    pub binding: u64,
}

/// Newly granted token. The caller must pass it to the client exactly once.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PairingGrant {
    pub client_id: String,
    pub token: String,
}

/// Result of a token authentication attempt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AuthResult {
    Accepted,
    Denied,
    Locked(Duration),
}

/// Errors from the pairing ceremony.
#[derive(Debug)]
pub enum PairingError {
    InvalidRequest(TrustError),
    NoPendingRequest,
    /// Another connection already has an unexpired challenge.
    Busy,
    IncorrectCode,
    Expired,
    Locked(Duration),
    Store(TrustError),
}

impl fmt::Display for PairingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest(error) => write!(formatter, "invalid pairing request: {error}"),
            Self::NoPendingRequest => formatter.write_str("no pairing request is pending"),
            Self::Busy => formatter.write_str("another pairing request is pending"),
            Self::IncorrectCode => formatter.write_str("pairing code is incorrect"),
            Self::Expired => formatter.write_str("pairing code has expired"),
            Self::Locked(remaining) => write!(
                formatter,
                "pairing is locked for {} seconds",
                remaining.as_secs()
            ),
            Self::Store(error) => write!(formatter, "could not persist pairing: {error}"),
        }
    }
}

impl std::error::Error for PairingError {}

/// Errors from reading or writing a trust store.
#[derive(Debug)]
pub enum TrustError {
    Io(io::Error),
    InvalidFile(serde_json::Error),
    Serialize(serde_json::Error),
    UnsupportedVersion(u8),
    InvalidClientId,
    InvalidDeviceName,
    InvalidTokenHash,
}

impl fmt::Display for TrustError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "trust store I/O error: {error}"),
            Self::InvalidFile(error) => write!(formatter, "invalid trust.json: {error}"),
            Self::Serialize(error) => write!(formatter, "could not serialize trust.json: {error}"),
            Self::UnsupportedVersion(version) => {
                write!(formatter, "unsupported trust.json version {version}")
            }
            Self::InvalidClientId => {
                formatter.write_str("client_id must be 16 lowercase hexadecimal characters")
            }
            Self::InvalidDeviceName => {
                formatter.write_str("device name must contain 1 to 128 non-control characters")
            }
            Self::InvalidTokenHash => {
                formatter.write_str("token hash must be 64 lowercase hexadecimal characters")
            }
        }
    }
}

impl std::error::Error for TrustError {}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct TrustFile {
    version: u8,
    clients: Vec<TrustedClient>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct TrustedClient {
    client_id: String,
    name: String,
    token_hash: String,
    created_at: u64,
}

struct PendingPairing {
    client_id: String,
    device_name: String,
    code: String,
    binding: u64,
    expires_at: SystemTime,
    failures: u8,
    locked_until: Option<SystemTime>,
}

#[derive(Default)]
struct FailureCounter {
    failures: u8,
    locked_until: Option<SystemTime>,
}

impl PendingPairing {
    fn lockout_remaining(&self, now: SystemTime) -> Option<Duration> {
        self.locked_until
            .and_then(|until| until.duration_since(now).ok())
    }
}

impl FailureCounter {
    fn lockout_remaining(&self, now: SystemTime) -> Option<Duration> {
        self.locked_until
            .and_then(|until| until.duration_since(now).ok())
    }
}

fn generate_pairing_code() -> String {
    let mut rng = OsRng;
    let limit = u32::MAX - (u32::MAX % 1_000_000);
    loop {
        let value = rng.next_u32();
        if value < limit {
            return format!("{:06}", value % 1_000_000);
        }
    }
}

fn random_token() -> String {
    let mut bytes = [0_u8; SECRET_KEY_LENGTH];
    OsRng.fill_bytes(&mut bytes);
    hex_encode(&bytes)
}

fn validate_client_id(client_id: &str) -> Result<(), TrustError> {
    if is_client_id(client_id) {
        Ok(())
    } else {
        Err(TrustError::InvalidClientId)
    }
}

fn is_client_id(client_id: &str) -> bool {
    client_id.len() == 16
        && client_id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_device_name(name: &str) -> Result<(), TrustError> {
    if !name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control) {
        Ok(())
    } else {
        Err(TrustError::InvalidDeviceName)
    }
}

fn validate_token_hash(hash: &str) -> Result<(), TrustError> {
    if hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(TrustError::InvalidTokenHash)
    }
}

fn is_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn unix_timestamp(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0_u8, |difference, (a, b)| difference | (a ^ b))
        == 0
}

fn write_new(path: &Path, secret: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(secret)?;
    file.sync_all()
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write;

    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(encoded, "{byte:02x}");
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{path::PathBuf, process};

    fn test_data_dir(name: &str) -> PathBuf {
        PathBuf::from("target").join(format!("andromon-trust-{name}-{}", process::id()))
    }

    #[test]
    fn persists_the_same_key_and_fingerprint() {
        let data_dir = test_data_dir("persist");
        fs::create_dir_all(&data_dir).unwrap();
        let legacy = [42_u8; SECRET_KEY_LENGTH];
        fs::write(data_dir.join("identity.key"), legacy).unwrap();
        let initial = HostIdentity::load_or_create(&data_dir).expect("creates identity");
        let loaded = HostIdentity::load_or_create(&data_dir).expect("loads identity");

        assert_eq!(initial.public_key_bytes(), loaded.public_key_bytes());
        assert_eq!(initial.fingerprint(), loaded.fingerprint());
        assert_eq!(initial.fingerprint().len(), 8);
        assert_eq!(fs::read(data_dir.join("identity.key")).unwrap(), legacy);
        fs::remove_dir_all(data_dir).expect("removes test data");
    }

    #[test]
    fn rejects_a_truncated_key() {
        let data_dir = test_data_dir("truncated");
        fs::create_dir_all(&data_dir).expect("creates test directory");
        fs::write(data_dir.join(IDENTITY_FILE), [0_u8; SECRET_KEY_LENGTH - 1])
            .expect("writes truncated key");

        assert!(matches!(
            HostIdentity::load_or_create(&data_dir),
            Err(IdentityError::InvalidKey(_))
        ));
        fs::remove_dir_all(data_dir).expect("removes test data");
    }

    #[test]
    fn pairing_persists_only_a_token_hash_and_authenticates_after_reload() {
        let data_dir = test_data_dir("pairing");
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        let mut store = TrustStore::load_or_create(&data_dir).expect("opens trust store");
        let challenge = store
            .start_pairing("a1b2c3d4e5f60718".to_owned(), "Test tablet".to_owned(), now)
            .expect("starts pairing");
        let grant = store
            .confirm_pairing(
                &challenge.code,
                challenge.binding,
                now + Duration::from_secs(1),
            )
            .expect("confirms pairing");
        let trust_file = fs::read_to_string(data_dir.join(TRUST_FILE)).expect("reads trust store");
        assert!(!trust_file.contains(&grant.token));
        assert!(trust_file.contains("token_hash"));

        let mut reloaded = TrustStore::load_or_create(&data_dir).expect("reloads trust store");
        assert_eq!(
            reloaded.authenticate(&grant.client_id, &grant.token, now + Duration::from_secs(2)),
            AuthResult::Accepted
        );
        fs::remove_dir_all(data_dir).expect("removes test data");
    }

    #[test]
    fn revocation_survives_reload_and_denies_the_previous_token() {
        let data_dir = test_data_dir("revocation");
        let now = SystemTime::now();
        let mut store = TrustStore::load_or_create(&data_dir).unwrap();
        let challenge = store
            .start_pairing("a1b2c3d4e5f60718".into(), "Tablet".into(), now)
            .unwrap();
        let grant = store
            .confirm_pairing(&challenge.code, challenge.binding, now)
            .unwrap();
        assert_eq!(store.devices()[0].name, "Tablet");
        assert!(store.revoke(&grant.client_id).unwrap());
        assert_eq!(store.devices(), Vec::<TrustedDevice>::new());
        let mut reloaded = TrustStore::load_or_create(&data_dir).unwrap();
        assert_eq!(
            reloaded.authenticate(&grant.client_id, &grant.token, now),
            AuthResult::Denied
        );
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn failed_pairing_save_does_not_authorize_an_unpersisted_device() {
        let data_dir = test_data_dir("failed-pairing-save");
        let now = SystemTime::now();
        let mut store = TrustStore::load_or_create(&data_dir).unwrap();
        let challenge = store
            .start_pairing("a1b2c3d4e5f60718".into(), "Tablet".into(), now)
            .unwrap();
        fs::create_dir(store.path.with_extension("json.new")).unwrap();
        assert!(
            store
                .confirm_pairing(&challenge.code, challenge.binding, now)
                .is_err()
        );
        assert!(!store.is_paired("a1b2c3d4e5f60718"));
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn failed_revocation_save_preserves_the_existing_grant() {
        let data_dir = test_data_dir("failed-revocation-save");
        let now = SystemTime::now();
        let mut store = TrustStore::load_or_create(&data_dir).unwrap();
        let challenge = store
            .start_pairing("a1b2c3d4e5f60718".into(), "Tablet".into(), now)
            .unwrap();
        let grant = store
            .confirm_pairing(&challenge.code, challenge.binding, now)
            .unwrap();
        fs::create_dir(store.path.with_extension("json.new")).unwrap();
        assert!(store.revoke(&grant.client_id).is_err());
        assert_eq!(
            store.authenticate(&grant.client_id, &grant.token, now),
            AuthResult::Accepted
        );
        fs::remove_dir_all(data_dir).unwrap();
    }

    #[test]
    fn pairing_locks_after_five_wrong_codes() {
        let data_dir = test_data_dir("lockout");
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        let mut store = TrustStore::load_or_create(&data_dir).expect("opens trust store");
        let challenge = store
            .start_pairing("a1b2c3d4e5f60718".to_owned(), "Test tablet".to_owned(), now)
            .expect("starts pairing");

        for _ in 0..4 {
            assert!(matches!(
                store.confirm_pairing("invalid", challenge.binding, now),
                Err(PairingError::IncorrectCode)
            ));
        }
        assert!(matches!(
            store.confirm_pairing("invalid", challenge.binding, now),
            Err(PairingError::Locked(remaining)) if remaining == PAIRING_LOCKOUT
        ));
        fs::remove_dir_all(data_dir).expect("removes test data");
    }

    #[test]
    fn authentication_locks_after_three_failures() {
        let data_dir = test_data_dir("auth-lockout");
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        let mut store = TrustStore::load_or_create(&data_dir).expect("opens trust store");
        for _ in 0..2 {
            assert_eq!(
                store.authenticate("a1b2c3d4e5f60718", &"a".repeat(64), now),
                AuthResult::Denied
            );
        }
        assert_eq!(
            store.authenticate("a1b2c3d4e5f60718", &"a".repeat(64), now),
            AuthResult::Locked(PAIRING_LOCKOUT)
        );
        fs::remove_dir_all(data_dir).expect("removes test data");
    }

    #[test]
    fn another_connection_cannot_replace_or_confirm_an_active_challenge() {
        let data_dir = test_data_dir("pair-binding");
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        let mut store = TrustStore::load_or_create(&data_dir).expect("opens trust store");
        let first = store
            .start_pairing("a1b2c3d4e5f60718".to_owned(), "First".to_owned(), now)
            .expect("first challenge");
        assert!(matches!(
            store.start_pairing("a1b2c3d4e5f60719".to_owned(), "Second".to_owned(), now),
            Err(PairingError::Busy)
        ));
        assert!(matches!(
            store.confirm_pairing(&first.code, first.binding ^ 1, now),
            Err(PairingError::NoPendingRequest)
        ));
        assert!(
            store
                .confirm_pairing(&first.code, first.binding, now)
                .is_ok()
        );
        fs::remove_dir_all(data_dir).expect("removes test data");
    }
}
