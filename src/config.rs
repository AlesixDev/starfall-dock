//! On-disk configuration: `%APPDATA%\starfall-dock\config.toml`.
//!
//! If the file is missing or does not parse, the defaults are used and written
//! right away, so the user has a template to edit.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub autohide: bool,
    pub show_trash: bool,
    pub show_desktop: bool,
    pub tooltip_delay_ms: u32,
    pub icon_size: u32,
    /// Register as an AppBar so that maximized windows stop at the edge of the
    /// dock instead of being covered by it.
    pub reserve_space: bool,
    /// Hide the Windows taskbar while the dock is running.
    pub hide_taskbar: bool,
    /// Top bar with clock, tray and system status.
    pub show_topbar: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            autohide: true,
            show_trash: true,
            show_desktop: true,
            tooltip_delay_ms: 500,
            icon_size: 40,
            reserve_space: true,
            hide_taskbar: true,
            show_topbar: true,
        }
    }
}

impl Config {
    /// `icon_size` is a logical value at 96 DPI; it is only scaled when
    /// rendering.
    pub fn icon_size_logical(&self) -> f32 {
        self.icon_size.clamp(16, 256) as f32
    }

    pub fn tooltip_delay(&self) -> u32 {
        self.tooltip_delay_ms.clamp(0, 5_000)
    }
}

pub fn config_path() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join("starfall-dock")
            .join("config.toml"),
    )
}

pub fn load() -> Config {
    let Some(path) = config_path() else {
        return Config::default();
    };
    if let Ok(text) = std::fs::read_to_string(&path)
        && let Ok(cfg) = toml::from_str::<Config>(&text)
    {
        // `serde(default)` fills in what is missing in memory, but the file
        // would still not mention it: an option added in a new version would
        // stay invisible to anyone with an old config. If keys are missing, the
        // file is rewritten with the user's values intact plus the missing
        // ones.
        if needs_rewrite(&text) {
            let _ = write(&cfg);
        }
        return cfg;
    }
    let cfg = Config::default();
    let _ = write(&cfg);
    cfg
}

/// Does the file have a different set of keys than `Config` defines today?
/// Covers both directions: new keys the user lacks, and keys from old versions
/// that no longer do anything and would only confuse.
fn needs_rewrite(text: &str) -> bool {
    let Ok(found) = toml::from_str::<toml::Table>(text) else {
        return false;
    };
    let Ok(expected) = toml::Table::try_from(Config::default()) else {
        return false;
    };
    expected.keys().any(|k| !found.contains_key(k))
        || found.keys().any(|k| !expected.contains_key(k))
}

pub fn write(cfg: &Config) -> std::io::Result<()> {
    let Some(path) = config_path() else {
        return Ok(());
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = toml::to_string_pretty(cfg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(path, text)
}
