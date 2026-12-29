//! The settings file, `~/.config/polydrop/config.toml`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Left out: the computer's own name.
    pub device_name: Option<String>,
    /// Left out: the user's download folder.
    pub download_dir: Option<PathBuf>,
    pub quick_share_enabled: bool,
    pub allow_unencrypted_hotspot: bool,
    pub airdrop_enabled: bool,
    pub history_enabled: bool,
    pub port: u16,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            device_name: None,
            download_dir: None,
            quick_share_enabled: true,
            allow_unencrypted_hotspot: false,
            airdrop_enabled: false,
            history_enabled: true,
            port: 8898,
        }
    }
}

impl Config {
    pub fn download_dir(&self) -> PathBuf {
        self.download_dir.clone().unwrap_or_else(|| {
            let dirs = directories::UserDirs::new();
            dirs.map_or_else(
                || PathBuf::from("."),
                |d| {
                    d.download_dir()
                        .map_or_else(|| d.home_dir().join("Downloads"), Path::to_path_buf)
                },
            )
        })
    }
}

/// The settings and the file they came from.
pub struct ConfigFile {
    path: PathBuf,
    /// Set when the file on disk could not be read. It is then never replaced.
    problem: Option<String>,
}

impl ConfigFile {
    pub fn load(path: PathBuf) -> (Self, Config) {
        let (config, problem) = match std::fs::read_to_string(&path) {
            Ok(text) => match toml::from_str(&text) {
                Ok(config) => (config, None),
                Err(e) => (Config::default(), Some(e.message().to_owned())),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Config::default(), None),
            Err(e) => (Config::default(), Some(e.to_string())),
        };
        (Self { path, problem }, config)
    }

    /// Why the defaults apply, when the file is there but invalid.
    pub fn problem(&self) -> Option<String> {
        let problem = self.problem.as_ref()?;
        Some(format!("{} is invalid: {problem}", self.path.display()))
    }

    pub fn save(&self, config: &Config) -> Result<()> {
        if let Some(problem) = self.problem() {
            bail!("{problem}. Fix or delete it, then restart the service.");
        }
        write_file(&self.path, &toml::to_string(config)?)
    }
}

/// Replaces a file in one step, readable by its owner only.
pub fn write_file(path: &Path, text: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let temporary = path.with_extension("tmp");
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    };
    write().with_context(|| format!("Cannot write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("polydrop-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("config.toml")
    }

    #[test]
    fn saved_settings_come_back() {
        let path = temporary("saved");
        let (file, mut config) = ConfigFile::load(path.clone());
        assert_eq!(config, Config::default());
        config.device_name = Some("Desk".into());
        file.save(&config).unwrap();
        assert_eq!(ConfigFile::load(path).1, config);
    }

    #[test]
    fn quick_share_stays_on_in_settings_from_older_versions() {
        let config: Config = toml::from_str("airdrop_enabled = true").unwrap();
        assert!(config.quick_share_enabled);
    }

    #[test]
    fn an_invalid_file_is_reported_and_kept() {
        let path = temporary("invalid");
        std::fs::write(&path, "port = \"many\"").unwrap();
        let (file, config) = ConfigFile::load(path.clone());
        assert_eq!(config, Config::default());
        assert!(file.problem().is_some());
        assert!(file.save(&config).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "port = \"many\"");
    }
}
