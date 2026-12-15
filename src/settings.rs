//! The user's settings, kept in a small TOML file in their configuration
//! folder and changed from the settings dialog.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::i18n::LanguageSetting;
use crate::tree::SizeMode;

/// Everything the settings dialog changes. A setting missing from the file
/// takes its default, so files written by older versions keep working.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Settings {
    /// Size the disk tab measures and sorts by at start.
    pub size_mode: SizeMode,
    /// What `d` does with entries in the disk tab.
    pub delete: DeleteMethod,
    /// Language of the interface.
    pub language: LanguageSetting,
}

/// How the disk tab gets rid of entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeleteMethod {
    /// Into the system trash, from where they can be restored.
    #[default]
    Trash,
    /// Removed at once, for good.
    Permanent,
}

impl DeleteMethod {
    pub fn toggled(self) -> Self {
        match self {
            DeleteMethod::Trash => DeleteMethod::Permanent,
            DeleteMethod::Permanent => DeleteMethod::Trash,
        }
    }
}

/// Written at the top of the file, as it is meant to be edited by the app.
const HEADER: &str = "# where-is-my-mem settings, written by its settings dialog (key `s`).\n";

impl Settings {
    /// Reads the settings at `path`. A missing file gives the defaults; a
    /// file that cannot be read or parsed is an error, with a short reason.
    pub fn load(path: &Path) -> Result<Settings, String> {
        match fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|e| e.message().to_owned()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// Writes the settings to `path`, creating its folder if needed. The
    /// file is replaced in one step, so a failed write leaves the old one.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let body = toml::to_string(self).map_err(io::Error::other)?;
        let temp = path.with_extension("toml.tmp");
        fs::write(&temp, format!("{HEADER}{body}"))?;
        fs::rename(&temp, path).inspect_err(|_| {
            let _ = fs::remove_file(&temp);
        })
    }
}

/// Where the settings are kept: `where-is-my-mem/config.toml` in the
/// configuration folder of the system (`$XDG_CONFIG_HOME` or `~/.config`
/// on Linux, `~/Library/Application Support` on macOS, `%APPDATA%` on
/// Windows). None when that folder is unknown.
pub fn default_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("where-is-my-mem").join("config.toml"))
}

#[cfg(windows)]
fn config_dir() -> Option<PathBuf> {
    absolute_var("APPDATA")
}

#[cfg(target_os = "macos")]
fn config_dir() -> Option<PathBuf> {
    absolute_var("HOME").map(|home| home.join("Library").join("Application Support"))
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn config_dir() -> Option<PathBuf> {
    absolute_var("XDG_CONFIG_HOME")
        .or_else(|| absolute_var("HOME").map(|home| home.join(".config")))
}

/// An environment variable holding an absolute path; relative ones are
/// ignored, as the XDG specification asks.
fn absolute_var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_gives_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings::load(&dir.path().join("config.toml")).unwrap();
        assert_eq!(settings, Settings::default());
        assert_eq!(settings.size_mode, SizeMode::Disk);
        assert_eq!(settings.delete, DeleteMethod::Trash);
        assert_eq!(settings.language, LanguageSetting::System);
    }

    #[test]
    fn saved_settings_load_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("config.toml");
        let settings = Settings {
            size_mode: SizeMode::Apparent,
            delete: DeleteMethod::Permanent,
            language: LanguageSetting::Italian,
        };
        settings.save(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# where-is-my-mem"));
        assert!(text.contains("size-mode = \"apparent\""), "{text}");
        assert!(text.contains("delete = \"permanent\""), "{text}");
        assert!(text.contains("language = \"italian\""), "{text}");
        assert_eq!(Settings::load(&path).unwrap(), settings);
        assert!(!path.with_extension("toml.tmp").exists());
    }

    #[test]
    fn missing_and_unknown_keys_are_tolerated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "delete = \"permanent\"\nfuture-option = 3\n").unwrap();
        assert_eq!(
            Settings::load(&path).unwrap(),
            Settings {
                size_mode: SizeMode::Disk,
                delete: DeleteMethod::Permanent,
                language: LanguageSetting::System,
            }
        );
    }

    #[test]
    fn a_bad_value_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "size-mode = \"huge\"\n").unwrap();
        let error = Settings::load(&path).unwrap_err();
        assert!(error.contains("variant"), "{error}");
    }
}
