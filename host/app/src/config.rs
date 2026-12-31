use std::{
    env, fmt, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

const CONFIG_FILE: &str = "config.toml";
const CONFIG_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct HostConfig {
    version: u32,
    pub(super) host_id: String,
    pub(super) host_name: String,
    pub(super) control_port: u16,
    pub(super) media_port: u16,
    pub(super) discovery_port: u16,
    pub(super) max_sessions: u8,
    #[serde(default = "default_language")]
    pub(super) language: String,
    #[serde(default = "default_encoder")]
    pub(super) encoder: String,
    #[serde(default)]
    pub(super) diagnostic_logging: bool,
    #[serde(default)]
    pub(super) usb_mode: bool,
    #[serde(default = "default_dark")]
    pub(super) dark_mode: bool,
}

fn default_dark() -> bool {
    true
}

fn default_encoder() -> String {
    "auto".into()
}

fn default_language() -> String {
    "auto".into()
}

impl HostConfig {
    pub(super) fn load_or_create(data_dir: &Path) -> Result<Self, ConfigError> {
        fs::create_dir_all(data_dir).map_err(ConfigError::Io)?;
        let config_path = data_dir.join(CONFIG_FILE);
        match fs::read_to_string(&config_path) {
            Ok(contents) => Self::parse(&contents),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let config = Self::defaults();
                match write_new(&config_path, &config) {
                    Ok(()) => Ok(config),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        let contents = fs::read_to_string(config_path).map_err(ConfigError::Io)?;
                        Self::parse(&contents)
                    }
                    Err(error) => Err(ConfigError::Io(error)),
                }
            }
            Err(error) => Err(ConfigError::Io(error)),
        }
    }

    fn parse(contents: &str) -> Result<Self, ConfigError> {
        let config: Self = toml::from_str(contents).map_err(ConfigError::Toml)?;
        config.validate()?;
        Ok(config)
    }

    fn defaults() -> Self {
        let host_name = env::var("COMPUTERNAME").unwrap_or_else(|_| "andromon-host".to_owned());
        Self {
            version: CONFIG_VERSION,
            host_id: generate_host_id(&host_name),
            host_name,
            control_port: 44_777,
            media_port: 44_778,
            discovery_port: 44_780,
            max_sessions: 4,
            language: default_language(),
            encoder: default_encoder(),
            diagnostic_logging: false,
            usb_mode: false,
            dark_mode: true,
        }
    }

    pub(super) fn save_logging(data_dir: &Path, enabled: bool) -> io::Result<()> {
        Self::save_flag(data_dir, "diagnostic_logging", enabled)
    }

    pub(super) fn save_flag(data_dir: &Path, name: &str, enabled: bool) -> io::Result<()> {
        let path = data_dir.join(CONFIG_FILE);
        let text = fs::read_to_string(&path)?;
        let mut table = text
            .parse::<toml::Table>()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        table.insert(name.to_owned(), toml::Value::Boolean(enabled));
        let serialized = toml::to_string_pretty(&table)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let temporary = data_dir.join(format!(
            "config-{}-{}.tmp",
            process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let result = (|| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            file.write_all(serialized.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, &path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if !matches!(self.encoder.as_str(), "auto" | "hardware" | "software") {
            return Err(ConfigError::Invalid(
                "encoder must be auto, hardware or software",
            ));
        }
        if !matches!(self.language.as_str(), "auto" | "ru" | "en") {
            return Err(ConfigError::Invalid("language must be auto, ru or en"));
        }
        if self.version != CONFIG_VERSION {
            return Err(ConfigError::UnsupportedVersion(self.version));
        }
        if self.host_id.len() != 8 || !self.host_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ConfigError::Invalid(
                "host_id must contain eight hexadecimal characters",
            ));
        }
        if self.host_name.trim().is_empty() {
            return Err(ConfigError::Invalid("host_name must not be empty"));
        }
        if self.control_port == 0 || self.media_port == 0 || self.discovery_port == 0 {
            return Err(ConfigError::Invalid("ports must be nonzero"));
        }
        if self.max_sessions == 0 || self.max_sessions > 4 {
            return Err(ConfigError::Invalid("max_sessions must be in 1..=4"));
        }
        Ok(())
    }
}

pub(super) fn default_data_dir() -> Result<PathBuf, ConfigError> {
    let app_data = env::var_os("APPDATA").ok_or(ConfigError::MissingAppData)?;
    Ok(PathBuf::from(app_data).join("andromon"))
}

#[derive(Debug)]
pub(super) enum ConfigError {
    Io(io::Error),
    Toml(toml::de::Error),
    MissingAppData,
    UnsupportedVersion(u32),
    Invalid(&'static str),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "configuration I/O error: {error}"),
            Self::Toml(error) => write!(formatter, "invalid configuration TOML: {error}"),
            Self::MissingAppData => formatter.write_str("APPDATA is not set"),
            Self::UnsupportedVersion(version) => {
                write!(formatter, "unsupported configuration version {version}")
            }
            Self::Invalid(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for ConfigError {}

fn write_new(path: &Path, config: &HostConfig) -> io::Result<()> {
    let serialized = toml::to_string_pretty(config)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(serialized.as_bytes())?;
    file.sync_all()
}

fn generate_host_id(host_name: &str) -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seed = format!("{host_name}:{timestamp}:{}", process::id());
    let hash = seed.bytes().fold(0x811C_9DC5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    format!("{hash:08x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_and_theme_preferences_survive_restart() {
        let directory = test_data_dir("ui-preferences");
        let initial = HostConfig::load_or_create(&directory).unwrap();
        assert!(initial.dark_mode);
        assert!(!initial.usb_mode);
        HostConfig::save_flag(&directory, "usb_mode", true).unwrap();
        HostConfig::save_flag(&directory, "dark_mode", false).unwrap();
        HostConfig::save_logging(&directory, true).unwrap();
        let loaded = HostConfig::load_or_create(&directory).unwrap();
        assert!(loaded.usb_mode && loaded.diagnostic_logging);
        assert!(!loaded.dark_mode);
        assert_eq!(initial.host_id, loaded.host_id);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn logging_preference_defaults_off_and_preserves_other_settings() {
        let directory = test_data_dir("logging");
        let initial = HostConfig::load_or_create(&directory).unwrap();
        assert!(!initial.diagnostic_logging);
        let path = directory.join(CONFIG_FILE);
        let text = fs::read_to_string(&path).unwrap() + "\ncustom_setting = 'preserve me'\n";
        fs::write(&path, text).unwrap();
        HostConfig::save_logging(&directory, true).unwrap();
        let enabled = HostConfig::load_or_create(&directory).unwrap();
        assert!(enabled.diagnostic_logging);
        assert_eq!(initial.host_id, enabled.host_id);
        HostConfig::save_logging(&directory, false).unwrap();
        let table = fs::read_to_string(&path)
            .unwrap()
            .parse::<toml::Table>()
            .unwrap();
        assert_eq!(table["custom_setting"].as_str(), Some("preserve me"));
        assert!(
            !HostConfig::load_or_create(&directory)
                .unwrap()
                .diagnostic_logging
        );
        fs::remove_dir_all(directory).unwrap();
    }

    fn test_data_dir(name: &str) -> PathBuf {
        PathBuf::from("target").join(format!("andromon-config-{name}-{}", process::id()))
    }

    #[test]
    fn creates_and_reuses_the_same_configuration() {
        let data_dir = test_data_dir("reuse");
        let initial = HostConfig::load_or_create(&data_dir).expect("creates config");
        let loaded = HostConfig::load_or_create(&data_dir).expect("loads config");

        assert_eq!(initial, loaded);
        assert!(data_dir.join(CONFIG_FILE).is_file());
        fs::remove_dir_all(data_dir).expect("removes test data");
    }

    #[test]
    fn rejects_invalid_persisted_values() {
        let contents = r#"
version = 1
host_id = "not-a-host-id"
host_name = "test"
control_port = 44777
media_port = 44778
discovery_port = 44780
max_sessions = 4
"#;

        assert!(matches!(
            HostConfig::parse(contents),
            Err(ConfigError::Invalid(_))
        ));
    }
}
