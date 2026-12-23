//! Settings in `config.toml`.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::log;

const FILE: &str = "config.toml";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub format_24h: bool,
    /// The city for the prayer times; without one they are off.
    pub city: Option<String>,
    /// How long before a prayer to remind; 0 for only when it begins.
    pub reminder_minutes: u32,
    pub prayer_sound: bool,
    /// CPU and memory use on the closed pill.
    pub show_stats: bool,
    pub show_hijri: bool,
    /// Days to add to the calculated Hijri date.
    pub hijri_correction: i32,
    /// The monitor for the pill, such as `\\.\DISPLAY1`; without one, or while it is not
    /// connected, the primary monitor.
    pub monitor: Option<String>,
    /// Length of the last timer that was started; without one it is a Pomodoro.
    pub timer_minutes: Option<u32>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            format_24h: true,
            city: None,
            reminder_minutes: 10,
            prayer_sound: true,
            show_stats: true,
            show_hijri: true,
            hijri_correction: 0,
            monitor: None,
            timer_minutes: None,
        }
    }
}

/// The folder for the settings and the log. It may not exist yet.
pub fn dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("Notchly")
}

/// Reads the settings. Whatever is missing gets its default. A damaged file is
/// renamed to `config.toml.bak`.
pub fn load(dir: &Path) -> Config {
    let path = dir.join(FILE);
    let config = fs::read_to_string(&path).and_then(|text| {
        toml::from_str(&text)
            .map_err(|error| io::Error::new(ErrorKind::InvalidData, error.message()))
    });
    config.unwrap_or_else(|error| {
        let damaged = error.kind() == ErrorKind::InvalidData;
        if error.kind() != ErrorKind::NotFound {
            log::failed("Membaca pengaturan", error);
        }
        if damaged && let Err(error) = fs::rename(&path, dir.join("config.toml.bak")) {
            log::failed("Mencadangkan pengaturan", error);
        }
        Config::default()
    })
}

pub fn save(dir: &Path, config: &Config) -> io::Result<()> {
    let text = toml::to_string(config).map_err(io::Error::other)?;
    fs::create_dir_all(dir)?;
    fs::write(dir.join(FILE), text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new folder, not created yet.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("notchly-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn missing_uses_default() {
        let dir = folder("missing");
        assert!(load(&dir).format_24h);
        assert!(!dir.exists());
        fs::create_dir(&dir).unwrap();
        assert!(load(&dir).format_24h);
        assert!(!dir.join("config.toml.bak").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn round_trip() {
        let dir = folder("round-trip");
        let changed = Config {
            format_24h: false,
            city: Some("Banda Aceh".into()),
            reminder_minutes: 0,
            prayer_sound: false,
            show_stats: false,
            show_hijri: false,
            hijri_correction: -1,
            monitor: Some(r"\\.\DISPLAY2".into()),
            timer_minutes: Some(45),
        };
        for config in [changed, Config::default()] {
            save(&dir, &config).unwrap();
            assert_eq!(load(&dir), config);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn broken_is_backed_up() {
        let dir = folder("broken");
        fs::create_dir(&dir).unwrap();
        // The last one is not UTF-8.
        for broken in [&b"[[["[..], b"format_24h = 5", b"\xFF\xFE["] {
            fs::write(dir.join("config.toml"), broken).unwrap();
            assert!(load(&dir).format_24h);
            assert_eq!(fs::read(dir.join("config.toml.bak")).unwrap(), broken);
            assert!(!dir.join("config.toml").exists());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn edited_by_hand() {
        let dir = folder("edited");
        fs::create_dir(&dir).unwrap();
        // A setting of a later version, a missing one, and the mark that Notepad adds.
        for (text, format_24h) in [
            ("format_24h = false\nnew = 1\n", false),
            ("", true),
            ("\u{FEFF}format_24h = false\r\n", false),
        ] {
            fs::write(dir.join("config.toml"), text).unwrap();
            assert_eq!(load(&dir).format_24h, format_24h, "{text:?}");
        }
        assert!(!dir.join("config.toml.bak").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
