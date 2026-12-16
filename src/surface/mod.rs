//! LeanShell surfaces compose built-in controls, not scripts. The "Now"
//! surface combines a local calendar with power, radios and playback.
//! Bundled TOML can be overridden in the channel's app-data surfaces folder.

pub mod nav;
pub mod radios;

use std::path::PathBuf;

use leanshell_core::calendar::{Cursor, Date, View};
use leanshell_core::command::matching::TextFilter;
use leanshell_core::command::refresh::Sources;
use leanshell_core::preview::{LevelChange, SampleLevel};
use serde::Deserialize;

use crate::commands::{Command, State, glyph, media, time};
use crate::search::{Action, Kind, ResultItem};
use crate::util;

const BUILT_IN: [(&str, &str); 5] = [
    ("calendar.toml", include_str!("calendar.toml")),
    ("wifi.toml", include_str!("wifi.toml")),
    ("bluetooth.toml", include_str!("bluetooth.toml")),
    ("now.toml", include_str!("now.toml")),
    ("sound.toml", include_str!("sound.toml")),
];
/// Shortest query that matches a surface's keywords.
const MIN_QUERY: usize = 3;
/// Volume change per Left or Right press on a slider.
pub const STEP: u32 = 5;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(rename = "part", default)]
    pub parts: Vec<Part>,
}

/// Something a surface shows. Each part resolves to one or more widgets.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Part {
    /// The local time, or a city's time with `city`.
    Clock {
        #[serde(default)]
        city: Option<String>,
    },
    /// A local week or month; the panel has no event or account provider.
    Calendar {
        #[serde(default)]
        expanded: bool,
    },
    Battery,
    Networks,
    Devices,
    Wifi,
    Bluetooth,
    /// The default output device's volume.
    Volume,
    /// Opens the native mixer without reading devices in the parent.
    Sound,
    /// Output devices to switch between.
    Outputs,
    /// One volume per app that plays sound.
    Apps,
    Media,
    /// Opens a file, folder, URL or `ms-settings:` page.
    Link {
        title: String,
        target: String,
        #[serde(default)]
        detail: String,
    },
}

/// What a slider changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Master,
    App(u32),
}

impl Target {
    pub fn command(self, percent: u32) -> Command {
        let percent = percent.min(100);
        match self {
            Target::Master => Command::Volume(percent),
            Target::App(pid) => Command::AppVolume { pid, percent },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Calendar {
        view: View,
        time: String,
        hover: Option<leanshell_core::calendar::Change>,
    },
    /// Shows a value, such as the time.
    Info {
        value: String,
    },
    Toggle {
        on: bool,
        command: Command,
    },
    /// 0 to 100.
    Slider {
        value: u32,
        muted: bool,
        target: Target,
    },
    /// Drawn as a slider but structurally cannot address a real device.
    SampleSlider(SampleLevel),
    /// One of several options; `selected` is the current one.
    Choice {
        options: Vec<(String, Command)>,
        selected: usize,
    },
    Buttons {
        buttons: Vec<(&'static str, Command)>,
    },
    Link {
        action: Action,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Widget {
    /// Stays the same while the state changes, such as "app:1234" for an
    /// app's volume, so the focus stays on it.
    pub id: String,
    pub label: String,
    pub detail: String,
    pub glyph: &'static str,
    /// Key into the icon map, drawn instead of the glyph.
    pub icon: Option<String>,
    /// Takes the surface's full width instead of half.
    pub wide: bool,
    pub input: Input,
    pub quiet: bool,
    pub footer: bool,
    pub editor: Option<String>,
}

/// Travel within a calendar; activation and focus stay with its host.
pub(crate) fn calendar_key(
    key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY,
) -> Option<leanshell_core::calendar::Change> {
    use leanshell_core::calendar::Change;
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    match key {
        VK_LEFT => Some(Change::Days(-1)),
        VK_RIGHT => Some(Change::Days(1)),
        VK_UP => Some(Change::Days(-7)),
        VK_DOWN => Some(Change::Days(7)),
        VK_PRIOR => Some(Change::PreviousMonth),
        VK_NEXT => Some(Change::NextMonth),
        VK_HOME => Some(Change::Today),
        _ => None,
    }
}

impl Widget {
    /// Given a view and clock label, no device or account queries are needed.
    pub(crate) fn calendar(label: &str, view: View, clock: String) -> Self {
        Self::new(
            label,
            time::calendar_date(view.selected),
            glyph::CLOCK,
            Input::Calendar {
                view,
                time: clock,
                hover: None,
            },
        )
    }

    /// A pointer hint never applies a change. If the window cannot tell us
    /// when the pointer leaves, skip highlighting rather than leave it stuck.
    pub(crate) fn point_calendar(
        &mut self,
        point: Option<(&leanshell_render::Rect, f32, f32)>,
        request_leave: impl FnOnce() -> bool,
    ) -> bool {
        let Input::Calendar { view, hover, .. } = &mut self.input else {
            return false;
        };
        let next = point.and_then(|(r, x, y)| leanshell_render::calendar::hit(r, *view, x, y));
        if *hover == next || (hover.is_none() && !request_leave()) {
            return false;
        }
        *hover = next;
        true
    }

    pub(crate) fn sample_slider(label: &str, level: SampleLevel) -> Self {
        let glyph = if level.muted { glyph::MUTED } else { glyph::VOLUME };
        Self::new(label, "", glyph, Input::SampleSlider(level))
    }

    pub(crate) fn edit_sample(&mut self, change: LevelChange) -> bool {
        let Input::SampleSlider(level) = &mut self.input else {
            return false;
        };
        let changed = level.change(change);
        self.glyph = if level.muted { glyph::MUTED } else { glyph::VOLUME };
        changed
    }

    fn new(label: impl Into<String>, detail: impl Into<String>, glyph: &'static str, input: Input) -> Self {
        let wide = matches!(
            input,
            Input::Calendar { .. }
                | Input::Slider { .. }
                | Input::SampleSlider(_)
                | Input::Choice { .. }
                | Input::Buttons { .. }
        );
        Widget {
            id: String::new(),
            label: label.into(),
            detail: detail.into(),
            glyph,
            icon: None,
            wide,
            input,
            quiet: false,
            footer: false,
            editor: None,
        }
    }

    /// Positions inside the widget that Left and Right move between.
    pub fn stops(&self) -> usize {
        match &self.input {
            Input::Choice { options, .. } => options.len(),
            Input::Buttons { buttons } => buttons.len(),
            _ => 1,
        }
    }

    /// Where the cursor starts when the widget gets focus.
    pub fn first_stop(&self) -> usize {
        match &self.input {
            Input::Choice { selected, .. } => *selected,
            Input::Buttons { buttons } => buttons.len() / 2,
            _ => 0,
        }
    }

    /// The command of the option or button at `stop`.
    pub fn command_at(&self, stop: usize) -> Option<&Command> {
        match &self.input {
            Input::Choice { options, .. } => options.get(stop).map(|(_, c)| c),
            Input::Buttons { buttons } => buttons.get(stop).map(|(_, c)| c),
            _ => None,
        }
    }

    /// Where the option or button with `command` is now.
    pub fn stop_of(&self, command: &Command) -> Option<usize> {
        (0..self.stops()).find(|&stop| self.command_at(stop) == Some(command))
    }

    /// The command or action Enter runs, with the cursor at `stop`.
    pub fn activate(&self, stop: usize) -> Option<Action> {
        match &self.input {
            Input::Info { .. } | Input::Calendar { .. } | Input::SampleSlider(_) => None,
            Input::Toggle { command, .. } => Some(Action::Command(command.clone())),
            Input::Slider { muted, target, .. } => match target {
                Target::Master => Some(Action::Command(Command::Mute(!muted))),
                Target::App(_) => None,
            },
            Input::Choice { options, selected } => options
                .get(stop)
                .filter(|_| stop != *selected)
                .map(|(_, c)| Action::Command(c.clone())),
            Input::Buttons { buttons } => buttons.get(stop).map(|(_, c)| Action::Command(c.clone())),
            Input::Link { action } => Some(action.clone()),
        }
    }

    fn matches(&self, filter: &TextFilter<'_>) -> bool {
        filter.occurs_in(&self.label) || filter.occurs_in(&self.detail)
    }
}

/// Built-in surfaces and the user's own.
pub struct Library {
    pub specs: Vec<Spec>,
    /// Problems with the user's files, as "name.toml: message".
    pub errors: Vec<String>,
    source: Option<SourceStamp>,
}

#[derive(PartialEq)]
struct SourceStamp {
    dir: PathBuf,
    files: Vec<(PathBuf, std::time::SystemTime, u64)>,
}
impl SourceStamp {
    fn read(dir: &std::path::Path) -> Option<Self> {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => Some(entries),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return None,
        };
        let mut files = Vec::new();
        if let Some(entries) = entries {
            for entry in entries {
                let path = entry.ok()?.path();
                if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("toml")) {
                    let metadata = std::fs::metadata(&path).ok()?;
                    files.push((path, metadata.modified().ok()?, metadata.len()));
                }
            }
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));
        Some(Self { dir: dir.into(), files })
    }
}

impl Library {
    pub fn dir() -> PathBuf {
        util::data_dir().join("surfaces")
    }

    pub fn load() -> Library {
        Self::load_from(&Self::dir())
    }

    pub fn reload(&mut self) {
        self.reload_from(&Self::dir());
    }

    fn reload_from(&mut self, dir: &std::path::Path) -> bool {
        let source = SourceStamp::read(dir);
        if source.is_some() && self.source == source {
            return false;
        }
        *self = Self::load_from(dir);
        true
    }

    fn load_from(dir: &std::path::Path) -> Library {
        let source = SourceStamp::read(dir);
        // Built-ins never change. Parse once, while preserving fresh user-file reads.
        static BUILT_INS: std::sync::OnceLock<Vec<Spec>> = std::sync::OnceLock::new();
        let mut specs = BUILT_INS
            .get_or_init(|| {
                BUILT_IN
                    .iter()
                    .map(|(name, text)| toml::from_str(text).unwrap_or_else(|e| panic!("{name}: {e}")))
                    .collect()
            })
            .clone();
        let mut errors = Vec::new();
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|dir| dir.filter_map(|entry| Some(entry.ok()?.path())).collect())
            .unwrap_or_default();
        files.retain(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("toml")));
        files.sort();
        for path in files {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            match std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|text| toml::from_str::<Spec>(&text).map_err(|e| e.message().to_string()))
                .and_then(|spec| spec.check().map(|()| spec))
            {
                // A user's surface replaces a built-in one with the same title.
                Ok(spec) => {
                    specs.retain(|s| !s.title.eq_ignore_ascii_case(&spec.title));
                    specs.push(spec);
                }
                Err(error) => errors.push(format!("{name}: {error}")),
            }
        }
        Library { specs, errors, source }
    }

    /// Rows for surfaces whose title or keywords start with the query's words.
    pub fn search(&self, query: &str) -> Vec<ResultItem> {
        let query = TextFilter::new(query);
        if !query.has_chars(MIN_QUERY) {
            return Vec::new();
        }
        self.specs
            .iter()
            .enumerate()
            .filter(|(_, spec)| {
                std::iter::once(&spec.title)
                    .chain(&spec.keywords)
                    .any(|keyword| query.prefix_of(keyword))
            })
            .map(|(index, spec)| {
                // Says it is LeanShell's own panel, since a Settings page often has the same title.
                let subtitle = if spec.description.is_empty() {
                    "LeanShell panel".to_string()
                } else {
                    format!("LeanShell panel · {}", spec.description)
                };
                ResultItem::new(Kind::Command, spec.title.clone(), subtitle, Action::Surface(index))
                    .glyph(GLYPH)
                    .verb("Open")
            })
            .collect()
    }
}

/// Where the focus starts: the first widget that does something, so a
/// clock or battery reading at the top does not hold it.
pub fn first_control(widgets: &[Widget]) -> usize {
    widgets
        .iter()
        .position(|w| {
            !matches!(
                w.input,
                Input::Info { .. }
                    | Input::Link {
                        action: Action::BackToNow
                    }
            )
        })
        .unwrap_or(0)
}

/// The way back stays visible even when a child filter has no matches.
/// Leave the first interactive control selected, not the navigation row.
pub(crate) fn back_to_now(no_matches: bool) -> Widget {
    let mut back = Widget::new(
        "‹ Back to Now",
        if no_matches { "Nothing matches · Esc" } else { "Esc" },
        GLYPH,
        Input::Link {
            action: Action::BackToNow,
        },
    );
    back.id = "nav:now".into();
    back.quiet = true;
    back.wide = true;
    back
}

/// Shown on surface rows.
pub const GLYPH: &str = "\u{E80A}";

/// The surface's widgets for the current state, keeping those that match `filter`.
pub fn resolve(spec: &Spec, state: &State, filter: &str, calendar: Cursor) -> Vec<Widget> {
    let filter = TextFilter::new(filter);
    spec.parts
        .iter()
        .enumerate()
        .flat_map(|(index, part)| {
            widgets(part, state, calendar).into_iter().map(move |mut widget| {
                if spec.title.eq_ignore_ascii_case("Now") {
                    widget.quiet = true;
                    widget.wide = true;
                }
                widget.id = match widget.input {
                    Input::Slider {
                        target: Target::App(pid),
                        ..
                    } => format!("app:{pid}"),
                    // Other parts make at most one widget.
                    _ => format!("part:{index}"),
                };
                widget
            })
        })
        .filter(|widget| widget.matches(&filter))
        .collect()
}

/// Extensions that would run a program. Links open pages, files and folders.
const RUNNABLE: [&str; 12] = [
    "exe", "com", "bat", "cmd", "ps1", "vbs", "vbe", "js", "jse", "wsf", "msi", "scr",
];

const LINK_SCHEMES: [&str; 4] = ["http", "https", "ms-settings", "mailto"];

/// Independent clocks and device state let a link-only page stay asleep.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Updates {
    pub clock: bool,
    pub sources: Sources,
}

impl Spec {
    pub(crate) fn updates(&self) -> Updates {
        let mut updates = Updates::default();
        for part in &self.parts {
            match part {
                Part::Clock { .. } | Part::Calendar { .. } => updates.clock = true,
                Part::Battery => updates.sources.include(Sources::BATTERY),
                Part::Wifi => updates.sources.include(Sources::WIFI),
                Part::Bluetooth => updates.sources.include(Sources::BLUETOOTH),
                Part::Volume => updates.sources.include(Sources::AUDIO),
                Part::Outputs => updates.sources.include(Sources::OUTPUTS),
                Part::Apps => updates.sources.include(Sources::MIXER),
                Part::Media => updates.sources.include(Sources::MEDIA),
                // Dedicated network and device panels own their radio workers.
                Part::Networks | Part::Devices | Part::Sound | Part::Link { .. } => {}
            }
        }
        updates
    }

    /// Checks what a valid TOML spec could still get wrong.
    fn check(&self) -> Result<(), String> {
        for part in &self.parts {
            if matches!(part, Part::Sound) && self.title.eq_ignore_ascii_case("Sound") {
                return Err("the Sound panel cannot link to itself".into());
            }
            if let Part::Link { title, target, .. } = part {
                let lower = target.trim().to_ascii_lowercase();
                // "C:\…" is a path; "https:…" is a scheme.
                let scheme = lower.split_once(':').map(|(s, _)| s).filter(|s| s.len() > 1);
                let allowed = match scheme {
                    Some(scheme) => LINK_SCHEMES.contains(&scheme),
                    None => {
                        let file = lower.rsplit(['\\', '/']).next().unwrap_or(&lower);
                        let extension = file.rsplit_once('.').map(|(_, ext)| ext);
                        !extension.is_some_and(|ext| RUNNABLE.contains(&ext))
                    }
                };
                if !allowed {
                    return Err(format!(
                        "link \"{title}\" can only open a web page, a Settings page, a file or a folder"
                    ));
                }
            }
        }
        Ok(())
    }
}

fn checking(label: &str, glyph: &'static str) -> Widget {
    Widget::new(label, "Checking…", glyph, Input::Info { value: "…".into() })
}

fn widgets(part: &Part, state: &State, calendar: Cursor) -> Vec<Widget> {
    match part {
        Part::Networks | Part::Devices => Vec::new(),
        Part::Clock { city } => clock(city.as_deref()),
        Part::Calendar { expanded } => {
            let now = time::local();
            let Some(today) = Date::new(now.year, now.month, now.day) else {
                return clock(None);
            };
            let view = calendar.view(today, time::first_weekday(), *expanded);
            vec![Widget::calendar("Calendar · Local time", view, now.time())]
        }
        Part::Battery => match state.battery {
            None => vec![checking("Battery", BATTERY)],
            Some(None) => Vec::new(),
            Some(Some(battery)) => {
                let detail = match (battery.charging, battery.plugged_in, battery.saver) {
                    (true, _, _) => "Charging",
                    (_, true, _) => "Plugged in",
                    (_, _, true) => "Battery saver",
                    _ => "On battery",
                };
                vec![Widget::new(
                    "Battery",
                    detail,
                    BATTERY,
                    Input::Info {
                        value: format!("{}%", battery.percent),
                    },
                )]
            }
        },
        Part::Wifi => match &state.wifi {
            None => vec![checking("Wi-Fi", glyph::WIFI)],
            Some(None) => Vec::new(),
            Some(Some(wifi)) => {
                let detail = match (&wifi.network, wifi.on) {
                    (Some(network), _) => network.clone(),
                    (None, true) => "Not connected".into(),
                    (None, false) => "Off".into(),
                };
                vec![Widget::new(
                    "Wi-Fi",
                    detail,
                    glyph::WIFI,
                    Input::Link {
                        action: Action::Panel("Wi-Fi"),
                    },
                )]
            }
        },
        Part::Bluetooth => match &state.bluetooth {
            None => vec![checking("Bluetooth", glyph::BLUETOOTH)],
            Some(None) => Vec::new(),
            Some(Some(bluetooth)) => {
                let detail = match bluetooth.connected.as_slice() {
                    _ if !bluetooth.on => "Off".to_string(),
                    [] => "No devices connected".into(),
                    [one] => one.clone(),
                    [first, rest @ ..] => format!("{first} and {} more", rest.len()),
                };
                vec![Widget::new(
                    "Bluetooth",
                    detail,
                    glyph::BLUETOOTH,
                    Input::Link {
                        action: Action::Panel("Bluetooth"),
                    },
                )]
            }
        },
        Part::Sound => vec![Widget::new(
            "Sound",
            "Output devices and app volumes",
            glyph::SPEAKER,
            Input::Link {
                action: Action::Panel("Sound"),
            },
        )],
        Part::Volume => match &state.audio {
            None => vec![checking("Volume", glyph::VOLUME)],
            Some(None) => Vec::new(),
            Some(Some(audio)) => vec![Widget::new(
                "Volume",
                audio.device.clone(),
                if audio.muted { glyph::MUTED } else { glyph::VOLUME },
                Input::Slider {
                    value: audio.volume,
                    muted: audio.muted,
                    target: Target::Master,
                },
            )],
        },
        Part::Outputs => {
            if state.outputs.len() < 2 {
                return Vec::new();
            }
            let selected = state.outputs.iter().position(|o| o.default).unwrap_or(0);
            vec![Widget::new(
                "Output",
                "",
                glyph::SPEAKER,
                Input::Choice {
                    options: state
                        .outputs
                        .iter()
                        .map(|o| (o.name.clone(), Command::Output(o.id.clone())))
                        .collect(),
                    selected,
                },
            )]
        }
        Part::Apps => state
            .sessions
            .iter()
            .map(|session| {
                let mut widget = Widget::new(
                    &session.name,
                    "",
                    glyph::VOLUME,
                    Input::Slider {
                        value: session.volume,
                        muted: session.muted,
                        target: Target::App(session.pid),
                    },
                );
                widget.icon = session.icon_key();
                widget
            })
            .collect(),
        Part::Media => match &state.media {
            Some(Some(playing)) => vec![media_widget(playing)],
            _ => Vec::new(),
        },
        Part::Link { title, target, detail } => {
            vec![Widget::new(
                title.clone(),
                detail.clone(),
                glyph::OPEN,
                Input::Link {
                    action: Action::Open(target.clone()),
                },
            )]
        }
    }
}

const BATTERY: &str = "\u{E83F}";

fn clock(city: Option<&str>) -> Vec<Widget> {
    let Some(city) = city else {
        let now = time::local();
        return vec![Widget::new(
            "Local time",
            now.short_date(),
            glyph::CLOCK,
            Input::Info { value: now.time() },
        )];
    };
    let Some((zone, name)) = time::find(city).into_iter().next() else {
        return vec![Widget::new(
            city,
            "Unknown city",
            glyph::CLOCK,
            Input::Info { value: "?".into() },
        )];
    };
    let Some(now) = time::in_zone(zone) else {
        return Vec::new();
    };
    vec![Widget::new(
        name,
        format!("{} · {}", now.short_date(), now.difference()),
        glyph::CLOCK,
        Input::Info { value: now.time() },
    )]
}

fn media_widget(playing: &media::State) -> Widget {
    let title = if playing.title.is_empty() {
        playing.app.clone()
    } else {
        playing.title.clone()
    };
    let detail = [playing.artist.as_str(), playing.app.as_str()]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let play = if playing.playing { glyph::PAUSE } else { glyph::PLAY };
    Widget::new(
        title,
        detail,
        play,
        Input::Buttons {
            buttons: vec![
                (glyph::PREVIOUS, Command::Media(media::Control::Previous)),
                (play, Command::Media(media::Control::toggle(playing.playing))),
                (glyph::NEXT, Command::Media(media::Control::Next)),
            ],
        },
    )
}

/// Applies a command to `state` before the worker confirms it, so a surface
/// shows the change at once.
pub fn apply(command: &Command, state: &mut State) {
    match command {
        Command::AppVolume { pid, percent } => {
            for session in state.sessions.iter_mut().filter(|s| s.pid == *pid) {
                session.volume = *percent;
                session.muted = false;
            }
        }
        Command::Output(id) => {
            for output in &mut state.outputs {
                output.default = output.id == *id;
            }
            if let (Some(Some(audio)), Some(output)) = (&mut state.audio, state.outputs.iter().find(|o| o.default)) {
                audio.device = output.name.clone();
            }
        }
        Command::Media(control @ (media::Control::Play | media::Control::Pause)) => {
            if let Some(Some(media)) = &mut state.media {
                media.playing = *control == media::Control::Play;
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{audio, battery};

    fn state() -> State {
        State {
            audio: Some(Some(audio::State {
                volume: 40,
                muted: false,
                device: "Speakers".into(),
            })),
            battery: Some(Some(battery::State {
                percent: 82,
                plugged_in: true,
                charging: false,
                saver: false,
            })),
            sessions: vec![audio::Session {
                pid: 7,
                exe: r"C:\Apps\Spotify.exe".into(),
                name: "Spotify".into(),
                volume: 60,
                muted: false,
            }],
            ..State::default()
        }
    }

    #[test]
    fn built_in_surfaces_parse() {
        let library = Library::load();
        assert!(library.specs.iter().any(|s| s.title == "Sound"));
        assert!(library.specs.iter().any(|s| s.title == "Now"));
    }

    #[test]
    fn sound_is_a_local_link_beside_the_existing_volume_slider() {
        let spec: Spec = toml::from_str(include_str!("now.toml")).unwrap();
        let rows = resolve(&spec, &state(), "", Cursor::default());
        let slider = rows
            .iter()
            .position(|w| {
                matches!(
                    w.input,
                    Input::Slider {
                        target: Target::Master,
                        ..
                    }
                )
            })
            .unwrap();
        let sound = &rows[slider + 1];
        assert!(sound.quiet && sound.wide);
        assert_eq!(sound.activate(0), Some(Action::Panel("Sound")));
        assert_eq!(rows[slider].activate(0), Some(Action::Command(Command::Mute(true))));
        assert_eq!(
            resolve(&spec, &State::default(), "app volumes", Cursor::default()),
            std::slice::from_ref(sound)
        );
    }

    #[test]
    fn back_is_available_but_does_not_take_initial_focus_from_a_control() {
        let sound: Spec = toml::from_str(include_str!("sound.toml")).unwrap();
        let mut rows = resolve(&sound, &state(), "", Cursor::default());
        rows.insert(0, back_to_now(false));
        assert_eq!(first_control(&rows), 1);
        assert_eq!(rows[0].activate(0), Some(Action::BackToNow));
        let rects = nav::layout(&rows, 664.0);
        assert_eq!(nav::neighbour(&rects, 1, nav::Direction::Up), Some(0));
        let empty = back_to_now(true);
        assert_eq!(empty.activate(0), Some(Action::BackToNow));
        assert!(empty.detail.contains("Nothing matches"));
    }

    #[test]
    fn old_now_specs_remain_opt_in_and_sound_cannot_link_to_itself() {
        let old: Spec = toml::from_str("title = 'Now'\n[[part]]\nkind = 'volume'").unwrap();
        assert_eq!(resolve(&old, &state(), "", Cursor::default()).len(), 1);
        let mut link: Spec = toml::from_str("title = 'Now'\n[[part]]\nkind = 'sound'").unwrap();
        assert!(link.check().is_ok());
        assert_eq!(link.updates(), Updates::default());
        link.title = "SOUND".into();
        assert!(link.check().is_err());
    }

    #[test]
    fn time_and_device_work_follow_the_visible_controls() {
        let mut spec: Spec = toml::from_str(include_str!("calendar.toml")).unwrap();
        spec.parts.clear();
        spec.parts.push(Part::Link {
            title: "Folder".into(),
            target: "sample".into(),
            detail: String::new(),
        });
        assert_eq!(spec.updates(), Updates::default());
        spec.parts.push(Part::Clock { city: None });
        assert!(spec.updates().clock && spec.updates().sources.is_empty());
        spec.parts.push(Part::Battery);
        assert!(spec.updates().clock);
        assert_eq!(spec.updates().sources, Sources::BATTERY);
        for (source, expected) in [
            (
                include_str!("sound.toml"),
                &[Sources::AUDIO, Sources::MIXER, Sources::OUTPUTS, Sources::MEDIA][..],
            ),
            (
                include_str!("now.toml"),
                &[
                    Sources::AUDIO,
                    Sources::BATTERY,
                    Sources::WIFI,
                    Sources::BLUETOOTH,
                    Sources::MEDIA,
                ][..],
            ),
            (include_str!("wifi.toml"), &[][..]),
            (include_str!("bluetooth.toml"), &[][..]),
        ] {
            let spec: Spec = toml::from_str(source).unwrap();
            let mut mask = Sources::default();
            for &item in expected {
                mask.include(item);
            }
            assert_eq!(spec.updates().sources, mask);
        }
    }

    #[test]
    fn calendar_browsing_does_not_dispatch_commands() {
        for (text, expanded) in [(include_str!("calendar.toml"), true), (include_str!("now.toml"), false)] {
            let spec: Spec = toml::from_str(text).unwrap();
            assert!(spec.updates().clock);
            assert_eq!(spec.updates().sources.is_empty(), expanded);
            let widgets = resolve(&spec, &state(), "calendar", Cursor::default());
            assert_eq!(widgets.len(), 1);
            let widget = &widgets[0];
            assert!(widget.wide);
            assert_eq!(widget.activate(0), None);
            let Input::Calendar { view, .. } = widget.input else {
                panic!("missing calendar");
            };
            assert_eq!(view.expanded, expanded);
            assert_eq!(view.selected, view.today);
        }
    }

    #[test]
    fn finds_surfaces_by_keyword() {
        let library = Library::load();
        let titles = |q: &str| library.search(q).into_iter().map(|r| r.title).collect::<Vec<_>>();
        assert_eq!(titles("mixer"), ["Sound"]);
        assert_eq!(titles("sou"), ["Sound"]);
        assert!(titles("so").is_empty());
    }

    #[test]
    fn resolves_parts_against_state() {
        let spec: Spec = toml::from_str(
            r#"
            title = "Test"
            [[part]]
            kind = "volume"
            [[part]]
            kind = "apps"
            [[part]]
            kind = "battery"
            [[part]]
            kind = "media"
            "#,
        )
        .unwrap();
        let widgets = resolve(&spec, &state(), "", Cursor::default());
        let labels: Vec<_> = widgets.iter().map(|w| w.label.as_str()).collect();
        // Nothing plays, so media has no widget.
        assert_eq!(labels, ["Volume", "Spotify", "Battery"]);
        assert_eq!(widgets[1].icon.as_deref(), Some(r"exe:c:\apps\spotify.exe"));
        assert_eq!(
            widgets[1].input,
            Input::Slider {
                value: 60,
                muted: false,
                target: Target::App(7)
            }
        );
        assert_eq!(resolve(&spec, &state(), "spot", Cursor::default()).len(), 1);
    }

    #[test]
    fn rejects_unknown_parts() {
        assert!(toml::from_str::<Spec>("title = \"X\"\n[[part]]\nkind = \"shell\"\n").is_err());
        assert!(toml::from_str::<Spec>("title = \"X\"\nscript = \"rm\"\n").is_err());
    }

    #[test]
    fn rejects_links_that_run_programs() {
        let spec = |target: &str| -> Spec {
            toml::from_str(&format!(
                "title = \"X\"\n[[part]]\nkind = \"link\"\ntitle = \"L\"\ntarget = '{target}'\n"
            ))
            .unwrap()
        };
        assert!(spec(r"C:\Tools\evil.EXE").check().is_err());
        assert!(spec(r"C:\Tools\setup.cmd").check().is_err());
        assert!(spec("ms-settings:display").check().is_ok());
        assert!(spec("https://example.com").check().is_ok());
        assert!(spec(r"C:\Users\me\Documents").check().is_ok());
        assert!(spec(r"D:\notes\plan.md").check().is_ok());
        assert!(spec("file:///C:/Tools/evil.exe").check().is_err());
        assert!(spec("search-ms:query=x").check().is_err());
    }

    #[test]
    fn keeps_widget_ids_while_state_changes() {
        let spec: Spec =
            toml::from_str("title = \"T\"\n[[part]]\nkind = \"volume\"\n[[part]]\nkind = \"apps\"\n").unwrap();
        let mut changed = state();
        changed.sessions[0].volume = 10;
        let ids = |s: &State| {
            resolve(&spec, s, "", Cursor::default())
                .into_iter()
                .map(|w| w.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&state()), ["part:0", "app:7"]);
        assert_eq!(ids(&state()), ids(&changed));
    }

    #[test]
    fn applies_app_volume_at_once() {
        let mut state = state();
        apply(&Command::AppVolume { pid: 7, percent: 20 }, &mut state);
        assert_eq!(state.sessions[0].volume, 20);
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    #[test]
    fn reloads_on_add_edit_remove_and_folder_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("custom.toml");
        let mut library = Library::load_from(dir.path());
        assert!(!library.reload_from(dir.path()));
        std::fs::write(&path, "invalid").unwrap();
        assert!(library.reload_from(dir.path()));
        assert_eq!(library.errors.len(), 1);
        assert!(!library.reload_from(dir.path()));
        std::fs::write(&path, "also invalid and a different size").unwrap();
        assert!(library.reload_from(dir.path()));
        std::fs::remove_file(path).unwrap();
        assert!(library.reload_from(dir.path()));
        assert!(library.errors.is_empty());
        let other = tempfile::tempdir().unwrap();
        assert!(library.reload_from(other.path()));
    }
}
