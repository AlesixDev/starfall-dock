use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item, Value};

/// What is seen through the background of the bars.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    #[default]
    None,
    Blur,
    Acrylic,
}

impl Effect {
    /// `ACCENT_STATE` of `SetWindowCompositionAttribute`.
    pub fn accent(self) -> Option<u32> {
        match self {
            Effect::None => None,
            Effect::Blur => Some(3),
            Effect::Acrylic => Some(4),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TopbarStyle {
    /// From edge to edge.
    #[default]
    Full,
    /// Rounded and separated from the edges.
    Floating,
    /// A separate block for each group.
    Islands,
}

/// Something the top bar can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Module {
    /// Opens the Start menu.
    Start,
    Search,
    /// Title of the active window.
    Window,
    Previous,
    /// Current song.
    Media,
    Next,
    Cpu,
    Memory,
    /// Arrow with the icons of the apps in the background.
    Tray,
    Network,
    Volume,
    Battery,
    /// Network, volume and battery, as a single button.
    Status,
    Clock,
    /// Shows the desktop.
    Desktop,
    Settings,
    Power,
}

impl Module {
    pub const ALL: [Module; 17] = [
        Module::Start,
        Module::Search,
        Module::Window,
        Module::Previous,
        Module::Media,
        Module::Next,
        Module::Cpu,
        Module::Memory,
        Module::Tray,
        Module::Network,
        Module::Volume,
        Module::Battery,
        Module::Status,
        Module::Clock,
        Module::Desktop,
        Module::Settings,
        Module::Power,
    ];

    /// As written in the config.
    pub fn name(self) -> &'static str {
        match self {
            Module::Start => "start",
            Module::Search => "search",
            Module::Window => "window",
            Module::Previous => "previous",
            Module::Media => "media",
            Module::Next => "next",
            Module::Cpu => "cpu",
            Module::Memory => "memory",
            Module::Tray => "tray",
            Module::Network => "network",
            Module::Volume => "volume",
            Module::Battery => "battery",
            Module::Status => "status",
            Module::Clock => "clock",
            Module::Desktop => "desktop",
            Module::Settings => "settings",
            Module::Power => "power",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Module::Start => "Inicio",
            Module::Search => "Buscar",
            Module::Window => "Ventana activa",
            Module::Previous => "Anterior",
            Module::Media => "Canción",
            Module::Next => "Siguiente",
            Module::Cpu => "CPU",
            Module::Memory => "RAM",
            Module::Tray => "Bandeja",
            Module::Network => "Red",
            Module::Volume => "Volumen",
            Module::Battery => "Batería",
            Module::Status => "Estado",
            Module::Clock => "Reloj",
            Module::Desktop => "Escritorio",
            Module::Settings => "Ajustes",
            Module::Power => "Apagar",
        }
    }
}

/// Keys of the parts of the top bar, from left to right.
pub const ZONES: [&str; 3] = ["topbar_left", "topbar_center", "topbar_right"];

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
    /// Where each bar is: `primary`, `secondary`, `all` or a number, counting
    /// from the primary monitor.
    pub dock_monitor: String,
    pub topbar_monitor: String,
    /// Hide the Windows taskbar while the dock is running.
    pub hide_taskbar: bool,
    /// Hide everything while a game is the active window, even in a window.
    pub hide_in_games: bool,
    /// Executables that are games, or are not, whatever is detected.
    pub games: Vec<String>,
    pub not_games: Vec<String>,
    /// Top bar with clock, tray and system status.
    pub show_topbar: bool,
    /// How solid the background of each bar is, from 0 to 100.
    pub dock_opacity: u32,
    pub topbar_opacity: u32,
    /// Gap between the dock and the edge of the screen, at 96 DPI.
    pub dock_margin: u32,
    /// At 96 DPI.
    pub topbar_height: u32,
    pub topbar_style: TopbarStyle,
    /// What goes in each part, from left to right. Whatever is in none of them
    /// is not shown.
    pub topbar_left: Vec<Module>,
    pub topbar_center: Vec<Module>,
    pub topbar_right: Vec<Module>,
    /// Windows date format (`ddd d MMM`); empty for no date.
    pub clock_date: String,
    pub clock_seconds: bool,
    /// Volume and battery with their percentage.
    pub topbar_percentages: bool,
    /// Separation from the edges when it does not take the full width.
    pub topbar_gap: u32,
    pub topbar_radius: u32,
    /// Percentage of the normal size.
    pub topbar_text_size: u32,
    /// Percentage the icon under the mouse grows to.
    pub dock_zoom: u32,
    /// Space between icons, at 96 DPI.
    pub dock_gap: u32,
    pub dock_radius: u32,
    /// Apps in the order the user left them. The rest go after.
    pub dock_order: Vec<String>,
    pub dock_effect: Effect,
    pub topbar_effect: Effect,
    /// Colors as `#rrggbb`.
    pub dock_color: String,
    pub topbar_color: String,
    /// Text and icons of the top bar.
    pub text_color: String,
    /// Thin line around the bars.
    pub borders: bool,
    /// Menus, panels and the song card open and close smoothly.
    pub animations: bool,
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
            dock_monitor: "primary".to_string(),
            topbar_monitor: "primary".to_string(),
            hide_taskbar: true,
            hide_in_games: true,
            games: Vec::new(),
            not_games: Vec::new(),
            show_topbar: true,
            dock_opacity: 78,
            topbar_opacity: 78,
            dock_margin: 0,
            topbar_height: 30,
            topbar_style: TopbarStyle::Full,
            topbar_left: Vec::new(),
            topbar_center: vec![Module::Media],
            topbar_right: vec![Module::Tray, Module::Status, Module::Clock, Module::Power],
            clock_date: "ddd d MMM".to_string(),
            clock_seconds: false,
            topbar_percentages: false,
            topbar_gap: 6,
            topbar_radius: 12,
            topbar_text_size: 100,
            dock_zoom: 120,
            dock_gap: 8,
            dock_radius: 12,
            dock_order: Vec::new(),
            dock_effect: Effect::None,
            topbar_effect: Effect::None,
            dock_color: "#18181c".to_string(),
            topbar_color: "#18181c".to_string(),
            text_color: "#ebebf0".to_string(),
            borders: true,
            animations: true,
        }
    }
}

impl Config {
    /// `icon_size` is a logical value at 96 DPI; it is only scaled when
    /// rendering.
    pub fn icon_size_logical(&self) -> f32 {
        self.icon_size.clamp(16, 256) as f32
    }

    pub fn dock_margin_logical(&self) -> f32 {
        self.dock_margin.min(100) as f32
    }

    pub fn topbar_height_logical(&self) -> f32 {
        self.topbar_height.clamp(24, 64) as f32
    }

    pub fn dock_gap_logical(&self) -> f32 {
        self.dock_gap.min(60) as f32
    }

    /// How much the icon under the mouse grows, as a factor.
    pub fn zoom(&self) -> f32 {
        self.dock_zoom.clamp(100, 200) as f32 / 100.0
    }

    pub fn topbar_gap_logical(&self) -> f32 {
        self.topbar_gap.min(60) as f32
    }

    pub fn text_scale(&self) -> f32 {
        self.topbar_text_size.clamp(60, 200) as f32 / 100.0
    }

    /// One of the `*_color` keys; the default one if it is not valid.
    pub fn color(&self, key: &str) -> [u8; 3] {
        let (value, default) = match key {
            "dock_color" => (&self.dock_color, [24, 24, 28]),
            "topbar_color" => (&self.topbar_color, [24, 24, 28]),
            _ => (&self.text_color, crate::render::WHITE),
        };
        parse_color(value).unwrap_or(default)
    }

    /// What goes in each of `ZONES`. A repeated module counts only once.
    pub fn zones(&self) -> [Vec<Module>; 3] {
        let mut seen = Vec::new();
        [&self.topbar_left, &self.topbar_center, &self.topbar_right].map(|zone| {
            let mut kept = Vec::new();
            for &module in zone {
                if !seen.contains(&module) {
                    seen.push(module);
                    kept.push(module);
                }
            }
            kept
        })
    }

    /// Index in `ZONES`; `None` if it is not shown.
    pub fn zone_of(&self, module: Module) -> Option<usize> {
        self.zones().iter().position(|zone| zone.contains(&module))
    }

    /// The modules that are in no zone.
    pub fn unused(&self) -> Vec<Module> {
        let used = self.zones().concat();
        let unused = Module::ALL.into_iter().filter(|m| !used.contains(m));
        unused.collect()
    }

    /// Takes a module to a position of a zone, or out of all of them.
    pub fn place(&mut self, module: Module, zone: Option<usize>, index: usize) {
        let mut zones = self.zones();
        for zone in &mut zones {
            zone.retain(|m| *m != module);
        }
        if let Some(zone) = zone {
            let index = index.min(zones[zone].len());
            zones[zone].insert(index, module);
        }
        [self.topbar_left, self.topbar_center, self.topbar_right] = zones;
    }

    /// Same config with one key changed; `None` if the value is not valid.
    pub fn with(&self, key: &str, value: toml::Value) -> Option<Config> {
        let mut table = toml::Table::try_from(self).ok()?;
        table.insert(key.to_string(), value);
        table.try_into().ok()
    }

    /// Text of a key, for the ones that hold a choice.
    pub fn text(&self, key: &str) -> Option<String> {
        let table = toml::Table::try_from(self).ok()?;
        Some(table.get(key)?.as_str()?.to_string())
    }

    pub fn tooltip_delay(&self) -> u32 {
        self.tooltip_delay_ms.clamp(0, 5_000)
    }
}

pub fn parse_color(text: &str) -> Option<[u8; 3]> {
    let hex = text.strip_prefix('#').filter(|h| h.len() == 6)?;
    let value = u32::from_str_radix(hex, 16).ok()?;
    let [_, r, g, b] = value.to_be_bytes();
    Some([r, g, b])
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

/// Back to the initial settings.
pub fn reset() {
    if let Some(path) = config_path() {
        let _ = write(&path, &defaults().to_string());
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
        match config.with(&key, value) {
            Some(valid) => config = valid,
            None => crate::util::dbg_log!("config: {key} no es válido"),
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
    fn reads_colors_and_choices() {
        let config =
            parse("dock_color = \"#0a141e\"\ndock_effect = \"blur\"\ntopbar_style = \"x\"\n")
                .unwrap();
        assert_eq!(config.color("dock_color"), [10, 20, 30]);
        assert_eq!(config.dock_effect, Effect::Blur);
        assert_eq!(config.topbar_style, TopbarStyle::Full);
        assert_eq!(config.text("dock_effect").as_deref(), Some("blur"));
        for bad in ["", "#fff", "0a141e", "#0a141g", "#ñañaña"] {
            assert_eq!(parse_color(bad), None);
        }
    }

    #[test]
    fn modules_move_between_zones() {
        use Module::*;
        let mut config = Config::default();
        config.place(Clock, Some(1), 0);
        config.place(Power, None, 0);
        assert_eq!(
            config.zones(),
            [vec![], vec![Clock, Media], vec![Tray, Status]]
        );
        assert_eq!(config.zone_of(Power), None);
        config.topbar_left = vec![Clock, Clock];
        assert_eq!(config.zones()[..2], [vec![Clock], vec![Media]]);
        for module in Module::ALL {
            let value = toml::Value::try_from(module).unwrap();
            assert_eq!(value.as_str(), Some(module.name()));
        }
    }

    #[test]
    fn accepts_a_byte_order_mark() {
        assert_eq!(parse("\u{feff}icon_size = 64\n").unwrap().icon_size, 64);
    }
}
