//! Read the latest config before each edit, then replace it atomically.

use std::{cell::OnceCell, io::Write, path::PathBuf};

use toml_edit::{DocumentMut, Item, Value};

pub use leanshell_core::config::{DEFAULT_CONFIG, MISSING_KEYS};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub hotkey: String,
    pub max_results: i64,
    pub theme: String,
    pub backdrop: String,
    pub show_recent: bool,
    pub search_url: String,
    pub file_search: bool,
    pub file_search_exclude: Vec<String>,
    pub file_search_everything: bool,
    pub position: String,
    pub dock: bool,
    pub dock_autohide: bool,
    pub dock_search_button: bool,
    /// `"pointer"`, `"main"`, or a screen's ID.
    pub dock_screen: String,
    /// `#RRGGBB` or `#RRGGBBAA`, or empty for the theme's colors.
    pub dock_color: String,
    pub dock_icon_size: i64,
    pub window_list: String,
    pub display_mode: String,
    pub panel_edge: String,
    pub panel_align: String,
    pub shell_mode: String,
    pub watchdog: bool,
    pub claim_win_key: bool,
    pub neuter_shell_hosts: bool,
    pub auto_reap_explorer: bool,
    pub claim_shell_chords: bool,
    pub wm_enabled: bool,
    pub wm_tiling: bool,
    pub wm_gap: i64,
    pub wm_borders: bool,
    pub wm_border_color: String,
    pub auto_update: String,
    pub update_check_hours: i64,
}

impl Default for Config {
    fn default() -> Self {
        Self::from_document(&DEFAULT_CONFIG.parse().expect("valid default config")).expect("valid default values")
    }
}

/// The normal, complete config needs neither fallback. Parse each at most
/// once per edit, without retaining TOML documents between user actions.
#[derive(Default)]
struct Fallbacks {
    defaults: OnceCell<DocumentMut>,
    missing: OnceCell<DocumentMut>,
}

impl Fallbacks {
    fn get<'a>(&'a self, doc: &'a DocumentMut, key: &str) -> &'a Item {
        // Match the shell's legacy key only when the new key is absent.
        doc.get(key)
            .or_else(|| {
                if key == "claim_win_key" {
                    doc.get("win_key")
                } else {
                    None
                }
            })
            .or_else(|| {
                self.missing
                    .get_or_init(|| MISSING_KEYS.parse().expect("valid missing keys"))
                    .get(key)
            })
            .unwrap_or_else(|| {
                &self
                    .defaults
                    .get_or_init(|| DEFAULT_CONFIG.parse().expect("valid default config"))[key]
            })
    }
}

fn unsigned(item: &Item, key: &str) -> Result<i64, String> {
    item.as_integer()
        .filter(|n| u32::try_from(*n).is_ok())
        .ok_or_else(|| format!("{key} must be a non-negative 32-bit whole number."))
}

impl Config {
    fn from_document(doc: &DocumentMut) -> Result<Self, String> {
        Self::read(doc, &Fallbacks::default())
    }

    fn read(doc: &DocumentMut, fallbacks: &Fallbacks) -> Result<Self, String> {
        let get = |key: &str| fallbacks.get(doc, key);
        let string = |key: &str| {
            get(key)
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{key} must be a string."))
        };
        let boolean = |key: &str| {
            get(key)
                .as_bool()
                .ok_or_else(|| format!("{key} must be true or false."))
        };
        let theme = string("theme")?;
        choice(&theme, &["system", "dark", "light"], "theme")?;
        let backdrop = string("backdrop")?;
        choice(&backdrop, &["acrylic", "mica", "solid"], "backdrop")?;
        let mut position = string("position")?;
        if position == "top" {
            "center".clone_into(&mut position);
        }
        choice(&position, &["center", "bottom"], "position")?;
        let window_list = string("window_list")?;
        choice(&window_list, &["always", "multiple", "off"], "window_list")?;
        let display_mode = string("display_mode")?;
        choice(&display_mode, &["dock", "panel", "center"], "display_mode")?;
        let panel_edge = string("panel_edge")?;
        choice(&panel_edge, &["bottom", "top", "left", "right"], "panel_edge")?;
        let panel_align = string("panel_align")?;
        choice(&panel_align, &["center", "left"], "panel_align")?;
        // Legacy companion values parse as exclusive in the shell, never as preview.
        let mut shell_mode = string("shell_mode")?;
        shell_mode.make_ascii_lowercase();
        if shell_mode == "companion" {
            "exclusive".clone_into(&mut shell_mode);
        }
        choice(&shell_mode, &["exclusive"], "shell_mode")?;
        let watchdog = boolean("watchdog")?;
        let claim_win_key = boolean("claim_win_key")?;
        let neuter_shell_hosts = boolean("neuter_shell_hosts")?;
        let auto_reap_explorer = boolean("auto_reap_explorer")?;
        let claim_shell_chords = boolean("claim_shell_chords")?;
        let wm_enabled = boolean("wm_enabled")?;
        let wm_tiling = boolean("wm_tiling")?;
        let wm_gap = unsigned(get("wm_gap"), "wm_gap")?.min(32);
        // Optional advanced setting without a control. A malformed value
        // still prevents the shell from loading the file.
        if let Some(item) = doc.get("panel_thickness") {
            unsigned(item, "panel_thickness")?;
        }
        let wm_borders = boolean("wm_borders")?;
        let wm_border_color = string("wm_border_color")?;
        validate_color(&wm_border_color)?;
        let auto_update = string("auto_update")?;
        choice(&auto_update, &["auto", "notify", "off"], "auto_update")?;
        let update_check_hours = unsigned(get("update_check_hours"), "update_check_hours")?.clamp(1, 168);
        let dock_icon_size = get("dock_icon_size")
            .as_integer()
            .filter(|value| *value >= 0)
            .ok_or("dock_icon_size must be a positive whole number of DIP.")?
            .clamp(24, 40);
        let dock_color = string("dock_color")?;
        validate_color(&dock_color)?;
        let dock_screen = string("dock_screen")?;
        let max_results = get("max_results")
            .as_integer()
            .filter(|value| *value >= 0)
            .ok_or("max_results must be a positive whole number.")?
            .clamp(1, 20);
        let file_search_exclude = get("file_search_exclude")
            .as_array()
            .ok_or("file_search_exclude must be a list of folder names.")?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| "Each excluded folder name must be a string.".into())
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Self {
            hotkey: string("hotkey")?,
            max_results,
            theme,
            backdrop,
            show_recent: boolean("show_recent")?,
            search_url: string("search_url")?,
            file_search: boolean("file_search")?,
            file_search_exclude,
            file_search_everything: boolean("file_search_everything")?,
            position,
            dock: boolean("dock")?,
            dock_autohide: boolean("dock_autohide")?,
            dock_search_button: boolean("dock_search_button")?,
            dock_screen,
            dock_color,
            dock_icon_size,
            window_list,
            display_mode,
            panel_edge,
            panel_align,
            shell_mode,
            watchdog,
            claim_win_key,
            neuter_shell_hosts,
            auto_reap_explorer,
            claim_shell_chords,
            wm_enabled,
            wm_tiling,
            wm_gap,
            wm_borders,
            wm_border_color,
            auto_update,
            update_check_hours,
        })
    }
}

fn choice(value: &str, choices: &[&str], key: &str) -> Result<(), String> {
    if choices.contains(&value) {
        Ok(())
    } else {
        Err(format!("{key} must be {}.", choices.join(", ")))
    }
}

pub fn validate_url(value: &str) -> Result<(), String> {
    if value.contains("{query}") {
        Ok(())
    } else {
        Err("Add {query} where the search text should go.".into())
    }
}

/// Accepts an empty color (the theme's) or `#RRGGBB` / `#RRGGBBAA`.
pub fn validate_color(value: &str) -> Result<(), String> {
    if leanshell_core::config::is_valid_color(value) {
        Ok(())
    } else {
        Err("Use #RRGGBB or #RRGGBBAA, or clear the color to reset it.".into())
    }
}

pub fn path() -> Result<PathBuf, String> {
    std::env::var_os("APPDATA")
        .map(|root| PathBuf::from(root).join(crate::channel::DATA_DIR).join("config.toml"))
        .ok_or_else(|| "Windows did not provide the AppData folder.".into())
}

pub struct Store {
    pub path: PathBuf,
}

impl Store {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn document(&self) -> Result<Option<DocumentMut>, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("Cannot read config.toml: {error}")),
        };
        text.parse()
            .map(Some)
            .map_err(|error| format!("Cannot parse config.toml: {error}"))
    }

    pub fn load(&self) -> Result<Config, String> {
        match self.document()? {
            Some(doc) => Config::from_document(&doc),
            None => Ok(Config::default()),
        }
    }

    /// Create the default file only when no config exists.
    pub fn ensure_exists(&self) -> Result<(), String> {
        if self.path.exists() {
            return Ok(());
        }
        let parent = self.path.parent().ok_or("The config path has no folder.")?;
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
        file.write_all(DEFAULT_CONFIG.as_bytes())
            .and_then(|()| file.as_file().sync_all())
            .map_err(|error| error.to_string())?;
        match file.persist_noclobber(&self.path) {
            Ok(_) => Ok(()),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(format!("Cannot create config.toml: {}", error.error)),
        }
    }

    pub fn set(&self, key: &str, mut value: Value) -> Result<Config, String> {
        validate_edit(key, &value)?;
        let existing = self.document()?;
        let saved = existing.is_some();
        let mut doc = existing.unwrap_or_else(|| DEFAULT_CONFIG.parse().expect("valid default config"));
        let fallbacks = Fallbacks::default();
        // Validate the latest contents even if the control appears unchanged.
        let current = Config::read(&doc, &fallbacks)?;
        if let Some(old) = doc.get(key).and_then(Item::as_value) {
            if saved && same_scalar(old, &value) {
                return Ok(current);
            }
            if let (Some(previous), Some(next)) = (old.as_array(), value.as_array_mut()) {
                // Keep comments and quoting on folder names that remain in the list.
                for entry in next.iter_mut() {
                    if let Some(existing) = previous.iter().find(|existing| existing.as_str() == entry.as_str()) {
                        *entry = existing.clone();
                    }
                }
                next.set_trailing(previous.trailing().clone());
                next.set_trailing_comma(previous.trailing_comma());
            }
            *value.decor_mut() = old.decor().clone();
        }
        doc[key] = Item::Value(value);
        let config = Config::read(&doc, &fallbacks)?;
        let parent = self.path.parent().ok_or("The config path has no folder.")?;
        std::fs::create_dir_all(parent).map_err(|error| format!("Cannot create the config folder: {error}"))?;
        let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
        file.write_all(doc.to_string().as_bytes())
            .and_then(|()| file.as_file().sync_all())
            .map_err(|error| format!("Cannot write config.toml: {error}"))?;
        // persist replaces the destination on Windows without a delete-then-rename gap.
        file.persist(&self.path)
            .map_err(|error| format!("Cannot replace config.toml: {}", error.error))?;
        Ok(config)
    }
}

/// Comparing values rather than their encoding avoids rewriting quotes,
/// comments or integer separators just to re-select an existing preset.
fn same_scalar(old: &Value, next: &Value) -> bool {
    match next {
        Value::String(s) => old.as_str() == Some(s.value()),
        Value::Integer(i) => old.as_integer() == Some(*i.value()),
        Value::Boolean(b) => old.as_bool() == Some(*b.value()),
        _ => false,
    }
}

fn validate_edit(key: &str, value: &Value) -> Result<(), String> {
    match key {
        "hotkey" => {
            crate::hotkey::parse(value.as_str().ok_or("Shortcut must be text.")?)?;
        }
        "search_url" => validate_url(value.as_str().ok_or("Search URL must be text.")?)?,
        "max_results" if !value.as_integer().is_some_and(|value| (1..=20).contains(&value)) => {
            return Err("Choose between 1 and 20 results.".into());
        }
        "position" if !matches!(value.as_str(), Some("center" | "bottom")) => {
            return Err("position must be center or bottom.".into());
        }
        "dock_icon_size" if !value.as_integer().is_some_and(|size| (24..=40).contains(&size)) => {
            return Err("Choose an app icon size between 24 and 40 DIP.".into());
        }
        "dock_color" => validate_color(value.as_str().ok_or("Dock color must be text.")?)?,
        "dock_screen" if !value.is_str() => {
            return Err("dock_screen must be text.".into());
        }
        "dock_search_button" if value.as_bool().is_none() => {
            return Err("dock_search_button must be true or false.".into());
        }
        "theme"
        | "backdrop"
        | "max_results"
        | "show_recent"
        | "file_search"
        | "file_search_exclude"
        | "file_search_everything"
        | "position"
        | "dock"
        | "dock_autohide"
        | "dock_search_button"
        | "dock_screen"
        | "dock_icon_size" => {}
        "window_list" if !matches!(value.as_str(), Some("always" | "multiple" | "off")) => {
            return Err("window_list must be always, multiple or off.".into());
        }
        "display_mode" if !matches!(value.as_str(), Some("dock" | "panel" | "center")) => {
            return Err("display_mode must be dock, panel or center.".into());
        }
        "panel_edge" if !matches!(value.as_str(), Some("bottom" | "top" | "left" | "right")) => {
            return Err("panel_edge must be bottom, top, left or right.".into());
        }
        "panel_align" if !matches!(value.as_str(), Some("center" | "left")) => {
            return Err("panel_align must be center or left.".into());
        }
        "shell_mode" if !matches!(value.as_str(), Some("exclusive" | "companion")) => {
            return Err("shell_mode must be exclusive.".into());
        }
        "watchdog" if value.as_bool().is_none() => {
            return Err("watchdog must be true or false.".into());
        }
        "claim_win_key" if value.as_bool().is_none() => {
            return Err("claim_win_key must be true or false.".into());
        }
        "neuter_shell_hosts" if value.as_bool().is_none() => {
            return Err("neuter_shell_hosts must be true or false.".into());
        }
        "auto_reap_explorer" if value.as_bool().is_none() => {
            return Err("auto_reap_explorer must be true or false.".into());
        }
        "claim_shell_chords" if value.as_bool().is_none() => {
            return Err("claim_shell_chords must be true or false.".into());
        }
        "wm_enabled" if value.as_bool().is_none() => {
            return Err("wm_enabled must be true or false.".into());
        }
        "wm_tiling" if value.as_bool().is_none() => {
            return Err("wm_tiling must be true or false.".into());
        }
        "wm_gap" if !value.as_integer().is_some_and(|gap| (0..=32).contains(&gap)) => {
            return Err("Choose a window gap between 0 and 32 DIP.".into());
        }
        "wm_borders" if value.as_bool().is_none() => {
            return Err("wm_borders must be true or false.".into());
        }
        "wm_border_color" => validate_color(value.as_str().ok_or("Border color must be text.")?)?,
        "auto_update" if !matches!(value.as_str(), Some("auto" | "notify" | "off")) => {
            return Err("auto_update must be auto, notify or off.".into());
        }
        "update_check_hours" if !value.as_integer().is_some_and(|hrs| (1..=168).contains(&hrs)) => {
            return Err("Choose a check interval between 1 and 168 hours.".into());
        }
        "window_list" | "display_mode" | "panel_edge" | "panel_align" | "shell_mode" | "watchdog" | "claim_win_key"
        | "neuter_shell_hosts" | "auto_reap_explorer" | "claim_shell_chords" | "wm_enabled" | "wm_tiling"
        | "wm_gap" | "wm_borders" | "auto_update" | "update_check_hours" => {}
        _ => return Err(format!("Unknown setting: {key}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_launcher() {
        let config = Config::default();
        assert_eq!(config.hotkey, "Alt+Space");
        assert_eq!(config.max_results, 8);
        assert_eq!(config.theme, "system");
        assert_eq!(config.backdrop, "acrylic");
        assert!(config.show_recent && config.file_search);
        assert_eq!(config.file_search_exclude.len(), 14);
        assert_eq!(config.position, "bottom");
        assert!(config.dock && config.dock_autohide);
        assert!(config.dock_search_button);
        assert_eq!(config.dock_screen, "pointer");
        assert!(config.dock_color.is_empty());
        assert_eq!(config.dock_icon_size, 32);
        // A config from Wisp 0.3 has no dock keys, as in the launcher.
        let old = Config::from_document(&"hotkey = 'Alt+Space'".parse().unwrap()).unwrap();
        assert!(!old.dock);
        assert_eq!(old.position, "center");
        assert_eq!(old.max_results, config.max_results);
        assert_eq!(config.window_list, "multiple");
        assert_eq!(config.display_mode, "dock");
        assert_eq!(config.panel_edge, "bottom");
        assert_eq!(config.panel_align, "center");
        assert_eq!(config.shell_mode, "exclusive");
        assert!(config.watchdog);
        assert!(config.claim_win_key);
        assert!(config.neuter_shell_hosts);
        assert!(config.auto_reap_explorer);
        assert!(config.claim_shell_chords);
        assert!(config.wm_enabled);
        assert!(!config.wm_tiling);
        assert_eq!(config.wm_gap, 8);
        assert!(config.wm_borders);
        assert_eq!(config.wm_border_color, "#0891B2");
        assert_eq!(config.auto_update, "auto");
        assert_eq!(config.update_check_hours, 6);
        assert_eq!(Config::from_document(&DEFAULT_CONFIG.parse().unwrap()).unwrap(), config);

        // Legacy Slint renderer and hide_taskbar keys in user configs are ignored cleanly.
        let legacy = Config::from_document(
            &"backend = 'slint'\nslint_renderer = 'vello'\nhide_taskbar = false"
                .parse()
                .unwrap(),
        )
        .unwrap();
        assert!(legacy.wm_enabled);
    }

    #[test]
    fn old_keys_match_shell_precedence_and_survive_unrelated_edits() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        for (keys, expected) in [
            ("win_key = false", false),
            ("win_key = false\nclaim_win_key = true", true),
            ("claim_win_key = false\nwin_key = true", false),
            ("claim_win_key = false\nwin_key = 'obsolete'", false),
        ] {
            let text = format!("{keys}\nposition = 'top'\nshell_mode = 'Companion'\nupdate_check_hours = 0\n");
            std::fs::write(&store.path, &text).unwrap();
            let (shell, _) = leanshell_core::Config::read_from_path(&store.path).unwrap();
            let settings = store.load().unwrap();
            assert_eq!(settings.claim_win_key, expected);
            assert_eq!(settings.claim_win_key, shell.claim_win_key);
            assert_eq!(shell.position, leanshell_core::Position::Center);
            assert_eq!(settings.position, "center");
            assert_eq!(shell.shell_mode, leanshell_core::ShellMode::Exclusive);
            assert_eq!(settings.shell_mode, "exclusive");
            assert_eq!(settings.update_check_hours, i64::from(shell.update_check_hours));
            assert_eq!(settings.update_check_hours, 1);
            let changed = store.set("show_recent", false.into()).unwrap();
            assert_eq!(changed.claim_win_key, expected);
            assert!(std::fs::read_to_string(&store.path).unwrap().starts_with(&text));
        }
    }

    #[test]
    fn typed_shell_fields_must_not_fall_back_on_invalid_input() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        for bad in [
            "display_mode = false",
            "panel_edge = 5",
            "panel_align = 0",
            "shell_mode = true",
            "watchdog = 0",
            "claim_win_key = 1",
            "win_key = []",
            "neuter_shell_hosts = 0",
            "auto_reap_explorer = 0",
            "claim_shell_chords = 'false'",
            "wm_enabled = 1",
            "wm_tiling = 1",
            "wm_borders = 1",
            "wm_border_color = 42",
            "auto_update = false",
            "file_search_everything = 'true'",
            "wm_gap = 4294967296",
            "update_check_hours = 4294967296",
            "panel_thickness = -1",
            "panel_thickness = 'wide'",
        ] {
            let text = format!("# keep\n{bad}\nshow_recent = true\n");
            assert!(leanshell_core::Config::parse(&text).is_err(), "{bad}");
            std::fs::write(&store.path, &text).unwrap();
            assert!(store.load().is_err(), "{bad}");
            // Neither an actual change nor an exact re-selection may
            // replace a file that the shell cannot load.
            for value in [false, true] {
                assert!(store.set("show_recent", value.into()).is_err(), "{bad}");
                assert_eq!(std::fs::read_to_string(&store.path).unwrap(), text);
            }
        }
    }

    #[test]
    fn reselecting_a_saved_scalar_preserves_its_original_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        // An explicit first save should still create a missing document.
        store.set("theme", "system".into()).unwrap();
        assert!(store.path.is_file());
        let text = "# hand edited\ntheme = 'dark' # keep\nmax_results = 1_0\nshow_recent = true";
        std::fs::write(&store.path, text).unwrap();
        for (key, value) in [
            ("theme", "dark".into()),
            ("max_results", 10.into()),
            ("show_recent", true.into()),
        ] {
            let config = store.set(key, value).unwrap();
            assert_eq!(config.theme, "dark");
            assert_eq!(config.max_results, 10);
            assert_eq!(std::fs::read_to_string(&store.path).unwrap(), text);
        }
    }

    #[test]
    fn preserves_comments_unknown_keys_and_latest_external_changes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        std::fs::write(
            &store.path,
            "# User note\nhotkey = 'Alt+Space' # Keep this\ncustom = 42\n",
        )
        .unwrap();
        store.set("hotkey", "Ctrl+F12".into()).unwrap();
        let saved = std::fs::read_to_string(&store.path).unwrap();
        assert!(saved.contains("# User note"));
        assert!(saved.contains("# Keep this"));
        assert!(saved.contains("custom = 42"));
        std::fs::write(&store.path, saved.replace("custom = 42", "custom = 99")).unwrap();
        store.set("show_recent", false.into()).unwrap();
        assert!(std::fs::read_to_string(&store.path).unwrap().contains("custom = 99"));
        assert!(!store.load().unwrap().show_recent);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn never_overwrites_broken_or_unreadable_config() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        for text in [
            "theme = [",
            "show_recent = 'yes'",
            "theme = 'blue'",
            "file_search_exclude = [42]",
        ] {
            std::fs::write(&store.path, text).unwrap();
            assert!(store.load().is_err());
            assert!(store.set("hotkey", "Ctrl+Space".into()).is_err());
            assert_eq!(std::fs::read_to_string(&store.path).unwrap(), text);
        }
        std::fs::write(&store.path, [0xff, 0xfe]).unwrap();
        assert!(store.set("hotkey", "Ctrl+Space".into()).is_err());
        assert_eq!(std::fs::read(&store.path).unwrap(), [0xff, 0xfe]);
    }

    #[test]
    fn keeps_comments_inside_folder_arrays() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        std::fs::write(
            &store.path,
            "file_search_exclude = [\n  # Keep generated files out\n  'target',\n  # Keep this note too\n]\n",
        )
        .unwrap();
        let array: toml_edit::Array = ["target", "build"].into_iter().collect();
        store.set("file_search_exclude", Value::Array(array)).unwrap();
        let saved = std::fs::read_to_string(&store.path).unwrap();
        assert!(saved.contains("# Keep generated files out"));
        assert!(saved.contains("'target'"));
        assert!(saved.contains("# Keep this note too"));
        assert_eq!(store.load().unwrap().file_search_exclude, ["target", "build"]);
    }

    #[test]
    fn creates_defaults_without_replacing_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("nested/config.toml"));
        store.ensure_exists().unwrap();
        assert_eq!(std::fs::read_to_string(&store.path).unwrap(), DEFAULT_CONFIG);
        std::fs::write(&store.path, "# Keep my file").unwrap();
        store.ensure_exists().unwrap();
        assert_eq!(std::fs::read_to_string(&store.path).unwrap(), "# Keep my file");
    }

    #[test]
    fn validates_edits_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("config.toml"));
        for (key, value) in [
            ("hotkey", Value::from("Ctrl")),
            ("search_url", "https://example.com".into()),
            ("max_results", 0.into()),
            ("max_results", 21.into()),
            ("theme", "blue".into()),
            ("window_list", "sometimes".into()),
            ("dock_icon_size", 23.into()),
            ("dock_icon_size", 41.into()),
            ("dock_color", "not-a-color".into()),
            ("dock_screen", 42.into()),
            ("dock_search_button", "yes".into()),
            ("unknown", true.into()),
        ] {
            assert!(store.set(key, value).is_err(), "{key}");
        }
        assert!(!store.path.exists());
        assert!(validate_url("https://example.com/?q={query}").is_ok());
        assert!(validate_url("https://example.com/?q={QUERY}").is_err());
        assert!(validate_color("").is_ok());
        assert!(validate_color("#1E3A8A").is_ok());
        assert!(validate_color("#1E3A8AC0").is_ok());
        assert!(validate_color("#123").is_err());
        assert_eq!(store.set("max_results", 20.into()).unwrap().max_results, 20);
        assert_eq!(store.set("dock_icon_size", 40.into()).unwrap().dock_icon_size, 40);
        assert_eq!(store.set("dock_color", "#1E3A8A".into()).unwrap().dock_color, "#1E3A8A");
        assert_eq!(store.set("dock_screen", "main".into()).unwrap().dock_screen, "main");
        assert!(
            !store
                .set("dock_search_button", false.into())
                .unwrap()
                .dock_search_button
        );
    }

    #[test]
    fn matches_launcher_result_clamping_and_rejects_negative_numbers() {
        for (value, expected) in [(0, 1), (30, 20), (5, 5)] {
            let doc = format!("max_results = {value}").parse().unwrap();
            assert_eq!(Config::from_document(&doc).unwrap().max_results, expected);
        }
        assert!(Config::from_document(&"max_results = -1".parse().unwrap()).is_err());
        // The launcher reads the size as unsigned, so Settings rejects a negative one too.
        assert!(Config::from_document(&"dock_icon_size = -1".parse().unwrap()).is_err());
    }

    #[test]
    fn clamps_app_icon_size_to_supported_range() {
        for (value, expected) in [(0, 24), (24, 24), (32, 32), (40, 40), (100, 40)] {
            let doc = format!("dock_icon_size = {value}").parse().unwrap();
            assert_eq!(Config::from_document(&doc).unwrap().dock_icon_size, expected);
        }
    }
}
