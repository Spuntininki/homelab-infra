use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Selects whether `make` targets execute over SSH on a remote host or directly in a local workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    #[default]
    RemoteSsh,
    Local,
}

/// Non-secret user connection and tunnel preferences persisted to `~/.config/homelab-gui/config.toml`.
///
/// Secrets (such as Vault values) must never be stored in this struct.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub mode: ExecutionMode,
    pub ssh_host: String,
    pub remote_repo_path: String,
    pub local_repo_path: String,
    pub use_sudo: bool,
    pub tunnel_local_port: u16,
    pub tunnel_remote_host: String,
    pub tunnel_remote_port: u16,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            mode: ExecutionMode::RemoteSsh,
            ssh_host: String::new(),
            remote_repo_path: "/opt/homelab-infra".to_owned(),
            local_repo_path: detect_default_local_repo(),
            use_sudo: false,
            tunnel_local_port: 8200,
            tunnel_remote_host: "127.0.0.1".to_owned(),
            tunnel_remote_port: 8200,
        }
    }
}

fn detect_default_local_repo() -> String {
    std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| ".".to_owned())
}

/// Returns the default configuration file path (`~/.config/homelab-gui/config.toml`).
pub fn default_config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("homelab-gui").join("config.toml"))
}

/// Loads non-secret configuration from `path`, falling back to defaults if the file is missing or malformed.
pub fn load_config_from(path: &Path) -> Result<AppConfig, String> {
    match fs::read_to_string(path) {
        Ok(raw) => toml::from_str(&raw).map_err(|err| format!("Invalid config TOML: {err}")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(AppConfig::default()),
        Err(err) => Err(format!("Failed to read config {}: {err}", path.display())),
    }
}

/// Persists non-secret configuration to `path`, creating parent directories as needed.
pub fn save_config_to(path: &Path, config: &AppConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Failed to create config dir {}: {err}", parent.display()))?;
    }
    let serialized =
        toml::to_string_pretty(config).map_err(|err| format!("Failed to serialize config: {err}"))?;
    fs::write(path, serialized)
        .map_err(|err| format!("Failed to write config {}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_config_file(label: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir()
            .join(format!("homelab-gui-test-{}-{}-{label}", std::process::id(), id))
            .join("config.toml")
    }

    #[test]
    fn missing_file_returns_default_config() {
        let path = temp_config_file("missing");
        let loaded = load_config_from(&path).expect("missing file should yield defaults");
        assert_eq!(loaded.mode, ExecutionMode::RemoteSsh);
        assert_eq!(loaded.remote_repo_path, "/opt/homelab-infra");
        assert_eq!(loaded.tunnel_local_port, 8200);
    }

    #[test]
    fn round_trip_save_and_load_preserves_fields() {
        let path = temp_config_file("roundtrip");
        let cfg = AppConfig {
            mode: ExecutionMode::Local,
            ssh_host: "homelab-vps".to_owned(),
            remote_repo_path: "/srv/homelab".to_owned(),
            local_repo_path: "/home/user/homelab-infra".to_owned(),
            use_sudo: true,
            tunnel_local_port: 18200,
            tunnel_remote_host: "127.0.0.1".to_owned(),
            tunnel_remote_port: 8200,
        };

        save_config_to(&path, &cfg).expect("save should succeed");
        let loaded = load_config_from(&path).expect("load should succeed");
        assert_eq!(loaded, cfg);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn malformed_toml_returns_error_instead_of_panicking() {
        let path = temp_config_file("malformed");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "mode = [invalid").unwrap();

        let err = load_config_from(&path).expect_err("malformed TOML must fail");
        assert!(err.contains("Invalid config TOML"));

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
