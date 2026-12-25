use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item, Value};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// How solid the background of each bar is, from 0 to 100.
    pub dock_opacity: u32,
    pub topbar_opacity: u32,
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
            dock_opacity: 78,
            topbar_opacity: 78,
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

/// Percentage to alpha. Never 0: Windows lets the mouse through where a layered
/// window is fully transparent.
pub fn alpha(opacity: u32) -> u8 {
    ((opacity.min(100) * 255 + 50) / 100).max(1) as u8
}

pub fn config_path() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join("starfall-dock")
            .join("config.toml"),
    )
}

/// `None` if the file cannot be read or is not valid TOML, for instance because
/// an editor is halfway through saving it.
pub fn read() -> Option<Config> {
    parse(&std::fs::read_to_string(config_path()?).ok()?)
}

pub fn load() -> Config {
    let Some(path) = config_path() else {
        return Config::default();
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            // An option added in a new version would stay invisible to anyone
            // with an old file: the missing keys are added to it.
            if let Some(filled) = add_missing(&text) {
                let _ = write(&path, &filled);
            }
            // A broken file is left alone, so that it can be fixed.
            parse(&text).unwrap_or_default()
        }
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                let _ = write(&path, &defaults().to_string());
            }
            Config::default()
        }
    }
}

/// Changes a single key in the file, keeping the rest as the user wrote it.
pub fn save(key: &str, value: impl Into<Value>) {
    let Some(path) = config_path() else {
        return;
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => defaults().to_string(),
        Err(_) => return,
    };
    let result = with_key(&text, key, value).map(|text| write(&path, &text));
    if !matches!(result, Some(Ok(()))) {
        crate::util::dbg_log!("config: no se pudo guardar {key}");
    }
}

/// Each key is checked on its own: one bad value falls back to its default
/// without dragging the others along.
fn parse(text: &str) -> Option<Config> {
    let found: toml::Table = toml::from_str(text).ok()?;
    let mut config = Config::default();
    for (key, value) in found {
        let mut candidate = toml::Table::try_from(&config).ok()?;
        candidate.insert(key.clone(), value);
        match candidate.try_into() {
            Ok(valid) => config = valid,
            Err(e) => crate::util::dbg_log!("config: {key}: {e}"),
        }
    }
    Some(config)
}

fn defaults() -> DocumentMut {
    toml::to_string(&Config::default())
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or_default()
}

/// `None` if nothing is missing or the text is not valid TOML.
fn add_missing(text: &str) -> Option<String> {
    let mut doc: DocumentMut = text.parse().ok()?;
    let before = doc.len();
    for (key, item) in defaults().iter() {
        if !doc.contains_key(key) {
            doc.insert(key, item.clone());
        }
    }
    (doc.len() != before).then(|| doc.to_string())
}

fn with_key(text: &str, key: &str, value: impl Into<Value>) -> Option<String> {
    let mut doc: DocumentMut = text.parse().ok()?;
    let mut value = value.into();
    // Changed in place: inserting would lose the comments around it.
    match doc.get_mut(key) {
        Some(item) => {
            if let Some(old) = item.as_value() {
                *value.decor_mut() = old.decor().clone();
            }
            *item = Item::Value(value);
        }
        None => {
            doc.insert(key, Item::Value(value));
        }
    }
    Some(doc.to_string())
}

/// Through a temporary file: a crash halfway must not leave it truncated.
fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension("toml.tmp");
    std::fs::write(&temp, text)?;
    std::fs::rename(temp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_value_does_not_reset_the_others() {
        let config = parse("icon_size = \"64\"\nshow_trash = false\n").unwrap();
        assert_eq!(config.icon_size, Config::default().icon_size);
        assert!(!config.show_trash);
    }

    #[test]
    fn broken_files_are_not_touched() {
        assert_eq!(parse("icon_size = "), None);
        assert_eq!(add_missing("icon_size = "), None);
        assert_eq!(with_key("icon_size = ", "autohide", true), None);
    }

    #[test]
    fn missing_keys_are_added_and_the_rest_is_kept() {
        let text = "# mine\nicon_size = \"64\" # big\nother = 1\n";
        let filled = add_missing(text).unwrap();
        assert!(filled.starts_with(text));
        assert!(filled.contains("autohide = true"));
        assert_eq!(add_missing(&filled), None);
    }

    #[test]
    fn saving_changes_one_key() {
        let text = "# mine\nautohide = true # note\nicon_size = 64\n";
        assert_eq!(
            with_key(text, "autohide", false).unwrap(),
            "# mine\nautohide = false # note\nicon_size = 64\n"
        );
    }

    #[test]
    fn opacity_never_lets_the_mouse_through() {
        assert_eq!([0, 50, 100, 900].map(alpha), [1, 128, 255, 255]);
    }

    #[test]
    fn accepts_a_byte_order_mark() {
        assert_eq!(parse("\u{feff}icon_size = 64\n").unwrap().icon_size, 64);
    }
}
