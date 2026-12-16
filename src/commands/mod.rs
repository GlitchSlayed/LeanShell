//! Built-in commands that read or change Windows state: Wi-Fi, Bluetooth,
//! volume, media, open windows, power, the time and Settings pages.
//!
//! Windows calls run on a worker thread, so typing never waits for them. The
//! launcher keeps the latest state the worker reported and builds results
//! from it; the worker posts a message when new state arrives.

pub mod appearance;
pub mod audio;
pub mod battery;
pub mod bluetooth;
pub mod bluetooth_audio;
pub mod media;
pub mod night_light;
pub mod open_windows;
pub mod power;
pub(crate) mod radio;
pub(crate) mod runtime;
pub mod settings;
pub mod time;
pub mod wifi;

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Shell::{IShellItem, SHCreateItemFromParsingName};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::HSTRING;

use leanshell_core::command::matching::{
    WindowMatcher, command_query, command_words, local_settings_prefix, quit_prefix, window_filter,
};
use leanshell_core::command::refresh::{Pending, Sources};
use leanshell_core::icons::{ExecutableIcons, IconDelta};

use crate::indexer::{self, IconPixels};
use crate::search::{Action, Drill, Kind, ResultItem};
use media::Control;
use power::Power;
use runtime::{Providers, Runtime};

const WIFI_SETTINGS: &str = "ms-settings:network-wifi";
const BLUETOOTH_SETTINGS: &str = "ms-settings:bluetooth";
const SOUND_SETTINGS: &str = "ms-settings:sound";
/// Opens the Windows network flyout, which asks for a new network's password.
const NETWORK_FLYOUT: &str = "ms-availablenetworks:";
const LOCATION_SETTINGS: &str = "ms-settings:privacy-location";
const WIFI_KEYWORDS: [&str; 4] = ["wifi", "wi-fi", "wireless", "wlan"];
const MAX_WINDOWS: usize = 30;
/// The worker reads the state again after this many requests or this long,
/// even if more requests wait.
const MAX_BATCH: usize = 16;
const MAX_BATCH_TIME: Duration = Duration::from_millis(250);

pub mod glyph {
    pub const WIFI: &str = "\u{E701}";
    pub const BLUETOOTH: &str = "\u{E702}";
    pub const VOLUME: &str = "\u{E767}";
    pub const MUTED: &str = "\u{E74F}";
    pub const SPEAKER: &str = "\u{E7F5}";
    pub const PLAY: &str = "\u{E768}";
    pub const PAUSE: &str = "\u{E769}";
    pub const NEXT: &str = "\u{E893}";
    pub const PREVIOUS: &str = "\u{E892}";
    pub const CLOCK: &str = "\u{E823}";
    pub const CALENDAR: &str = "\u{E787}";
    pub const WINDOW: &str = "\u{E737}";
    pub const CLOSE: &str = "\u{E711}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const CHECK: &str = "\u{E73E}";
    pub const LOCK: &str = "\u{E72E}";
    pub const OPEN: &str = "\u{E785}";
    pub const LOCATION: &str = "\u{E81D}";
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Surface navigation and selection, handled by the launcher.
    RadioView(bool),
    RadioSelect(String),
    NightLight(bool),
    LightMode(bool),
    WindowControl(open_windows::Target, open_windows::Control),
    WifiPower(bool),
    WifiConnect(String),
    BluetoothPower(bool),
    Volume(u32),
    Mute(bool),
    /// Sets an app's volume, as the Volume mixer does.
    AppVolume {
        pid: u32,
        percent: u32,
    },
    /// Makes the output device with this ID the default.
    Output(String),
    Media(Control),
    FocusWindow(open_windows::WindowId),
    CloseWindow(open_windows::WindowId),
    Power(Power),
    /// Toggle dynamic window tiling on the active monitor.
    WmToggleTiling,
    /// Re-tile open windows on the active monitor.
    WmTileNow,
    /// Open the Direct2D Task View (`Win+Tab`) overlay.
    WmTaskView,
    /// Snap the previous foreground window in a direction.
    WmSnap(leanshell_core::SnapDirection),
    /// Quits LeanShell. The launcher handles it, so the worker never sees it.
    Quit,
    /// Opens LeanShell's own Settings. The launcher handles it too.
    LeanShellSettings,
    /// Checks for and installs updates immediately. Handled by the launcher.
    UpdateNow,
}

impl Command {
    /// Toggles and adjustments keep the launcher open and show the new state.
    pub fn stays_open(&self) -> bool {
        !matches!(
            self,
            Command::WifiConnect(_)
                | Command::FocusWindow(_)
                | Command::WindowControl(_, _)
                | Command::Power(_)
                | Command::WmToggleTiling
                | Command::WmTileNow
                | Command::WmTaskView
                | Command::WmSnap(_)
                | Command::Quit
                | Command::LeanShellSettings
                | Command::UpdateNow
        )
    }
}

/// The latest state the worker reported. `None` until the first check, and
/// `Some(None)` if the PC lacks the device (or, for media, nothing plays).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub night_light: Option<bool>,
    pub color_modes: Option<[bool; 2]>,
    pub wifi: Option<Option<wifi::State>>,
    pub bluetooth: Option<Option<bluetooth::State>>,
    pub audio: Option<Option<audio::State>>,
    pub media: Option<Option<media::State>>,
    pub battery: Option<Option<battery::State>>,
    pub windows: Vec<open_windows::Window>,
    /// Apps that play sound on the default output device.
    pub sessions: Vec<audio::Session>,
    /// Active output devices, the default first.
    pub outputs: Vec<audio::Output>,
}

impl State {
    /// An omitted provider means no new information, not an empty list or
    /// a missing device. A pending command owns its optimistic controls until
    /// the worker follows up with a complete, acknowledged read.
    pub fn merge(&mut self, mut next: Self, sources: Sources, pending: bool) -> bool {
        fn replace<T: PartialEq>(old: &mut T, new: T) -> bool {
            if *old == new {
                return false;
            }
            *old = new;
            true
        }
        let mut changed = false;
        if sources.has(Sources::APPEARANCE) {
            changed |= replace(&mut self.night_light, next.night_light);
            changed |= replace(&mut self.color_modes, next.color_modes);
        }
        if sources.has(Sources::BATTERY) {
            changed |= replace(&mut self.battery, next.battery);
        }
        if sources.has(Sources::MIXER) {
            if pending {
                for session in &mut next.sessions {
                    if let Some(old) = self
                        .sessions
                        .iter()
                        .find(|s| s.pid == session.pid && s.exe == session.exe)
                    {
                        session.volume = old.volume;
                        session.muted = old.muted;
                    }
                }
            }
            changed |= replace(&mut self.sessions, next.sessions);
        }
        if pending {
            return changed;
        }
        if sources.has(Sources::WINDOWS) {
            changed |= replace(&mut self.windows, next.windows);
        }
        if sources.has(Sources::WIFI) {
            changed |= replace(&mut self.wifi, next.wifi);
        }
        if sources.has(Sources::BLUETOOTH) {
            changed |= replace(&mut self.bluetooth, next.bluetooth);
        }
        if sources.has(Sources::AUDIO) {
            changed |= replace(&mut self.audio, next.audio);
        }
        if sources.has(Sources::MEDIA) {
            changed |= replace(&mut self.media, next.media);
        }
        if sources.has(Sources::OUTPUTS) {
            changed |= replace(&mut self.outputs, next.outputs);
        }
        changed
    }
}

/// The launcher is the sole owner. Queued work and completed replies only
/// borrow its identity, so A → B → A cannot revive the first A.
pub struct ListTicket(Weak<Drill>);
impl ListTicket {
    pub fn current(&self) -> Option<Drill> {
        // Return a copy: do not keep the list alive while a provider blocks.
        self.0.upgrade().as_deref().copied()
    }
}

pub enum Event {
    /// New state, loaded and retired icons, and how many commands the worker
    /// had run when it read the state.
    State(Box<State>, IconDelta<Arc<IconPixels>>, u64, Sources),
    /// The items of a list that Tab opened.
    List(ListTicket, Vec<ResultItem>),
    Failed(String),
}

enum Request {
    Refresh(Arc<Pending>),
    List(ListTicket),
    Run(Command),
}

pub struct Commands {
    requests: Sender<Request>,
    active_list: Option<Arc<Drill>>,
    refresh_pending: Arc<Pending>,
}

impl Commands {
    fn new(requests: Sender<Request>) -> Self {
        Self {
            requests,
            active_list: None,
            refresh_pending: Arc::new(Pending::default()),
        }
    }

    pub fn spawn(hwnd: HWND, notify_msg: u32, icon_size: i32) -> (Commands, Receiver<Event>) {
        let (requests, rx) = channel();
        let (events, events_rx) = channel();
        let hwnd = hwnd.0 as isize;
        let spawned = std::thread::Builder::new().name("commands".into()).spawn(move || {
            worker(rx, events, icon_size, move || unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as _)), notify_msg, WPARAM(0), LPARAM(0));
            })
        });
        if let Err(e) = spawned {
            eprintln!("Warning: could not start commands thread: {e}");
        }
        (Commands::new(requests), events_rx)
    }

    /// Only one refresh may wait in the queue. Actions still enqueue in
    /// order and force a fresh state after they run.
    pub fn refresh(&self) {
        self.refresh_for(Sources::ALL);
    }

    pub fn refresh_for(&self, sources: Sources) {
        if self.refresh_pending.request(sources)
            && self
                .requests
                .send(Request::Refresh(Arc::clone(&self.refresh_pending)))
                .is_err()
        {
            self.refresh_pending.take();
        }
    }

    /// None means loading. A disconnected worker gets an immediate, useful
    /// fallback instead of leaving the launcher on a permanent spinner.
    pub fn start_list(&mut self, drill: Drill) -> Option<Vec<ResultItem>> {
        let owner = Arc::new(drill);
        let ticket = ListTicket(Arc::downgrade(&owner));
        self.active_list = Some(owner);
        if self.requests.send(Request::List(ticket)).is_err() {
            self.cancel_list();
            return Some(unavailable_list(drill));
        }
        None
    }

    pub fn cancel_list(&mut self) {
        self.active_list = None;
    }

    /// Runs a command on the worker thread, then reads the state again. State
    /// events count the commands run so far, in the order of these calls.
    #[must_use = "only show optimistic state for queued commands"]
    pub fn run(&self, command: Command) -> bool {
        self.requests.send(Request::Run(command)).is_ok()
    }
}

fn worker(requests: Receiver<Request>, events: Sender<Event>, icon_size: i32, notify: impl Fn()) {
    // WinRT also initializes COM. Keep both possible guards in this
    // scope until the worker's state and any queued requests have dropped.
    let runtime = Runtime::enter().ok();
    let fallback;
    let providers = if runtime.is_some() {
        Providers::WinRt
    } else {
        fallback = leanshell_platform_win::ComApartment::mta().ok();
        if fallback.is_some() {
            Providers::ComOnly
        } else {
            Providers::Win32Only
        }
    };
    let send = |event| {
        if events.send(event).is_ok() {
            notify();
        }
    };
    let mut executable_icons = ExecutableIcons::default();
    let mut ran = 0;
    let mut night_light_written = 0;
    let mut refresh = |ran: u64, sources: Sources| {
        let state = read_state(providers, sources);
        let windows = sources
            .has(Sources::WINDOWS)
            .then(|| state.windows.iter().map(|w| w.exe.as_str()));
        let sessions = sources
            .has(Sources::MIXER)
            .then(|| state.sessions.iter().map(|s| s.exe.as_str()));
        let icons = executable_icons.refresh_sources(windows, sessions, |path| {
            if providers.com() {
                exe_icon(path, icon_size).map(Arc::new)
            } else {
                None
            }
        });
        send(Event::State(Box::new(state), icons, ran, sources));
    };
    // Requests read ahead while checking for newer toggles; handled first.
    let mut queued = VecDeque::new();
    while let Some(first) = queued.pop_front().or_else(|| requests.recv().ok()) {
        // Handle the queued requests, then read the state once. Holding a
        // slider key queues many volume changes.
        let started = Instant::now();
        let mut needed = Sources::default();
        let mut handled = 0;
        let mut next = Some(first);
        while let Some(request) = next.take() {
            handled += 1;
            match request {
                Request::Refresh(pending) => {
                    // Release before reading: changes while a provider is
                    // running must be able to schedule one follow-up read.
                    needed.include(pending.take());
                }
                Request::List(ticket) => {
                    if let Some(drill) = ticket.current() {
                        let items = list_items(drill, providers);
                        if ticket.current().is_some() {
                            send(Event::List(ticket, items));
                        }
                    }
                }
                Request::Run(command) => {
                    let skipped = superseded(&command, &requests, &mut queued);
                    let result = if skipped {
                        Ok(())
                    } else if !providers.accepts(&command) {
                        Err("Windows device controls are unavailable. Try opening Settings instead.".into())
                    } else {
                        match &command {
                            Command::NightLight(on) => night_light::set(*on, &mut night_light_written),
                            Command::LightMode(light) => appearance::set(*light),
                            Command::WindowControl(target, control) => target.run(*control),
                            Command::WifiPower(on) => wifi::set_power(*on),
                            Command::WifiConnect(profile) => wifi::connect(profile),
                            Command::BluetoothPower(on) => bluetooth::set_power(*on),
                            Command::Volume(percent) => audio::set_volume(*percent),
                            Command::Mute(muted) => audio::set_mute(*muted),
                            Command::AppVolume { pid, percent } => audio::set_app_volume(*pid, *percent),
                            Command::Output(id) => audio::set_output(id),
                            Command::Media(control) => media::control(*control),
                            Command::FocusWindow(id) => open_windows::focus(*id),
                            Command::CloseWindow(id) => open_windows::close(*id),
                            Command::Power(power) => power::run(*power),
                            Command::WmToggleTiling
                            | Command::WmTileNow
                            | Command::WmTaskView
                            | Command::WmSnap(_)
                            | Command::Quit
                            | Command::LeanShellSettings
                            | Command::UpdateNow
                            | Command::RadioView(_)
                            | Command::RadioSelect(_) => Ok(()),
                        }
                    };
                    let completed = result.is_ok() && !skipped;
                    if let Err(error) = result {
                        send(Event::Failed(error));
                    }
                    // Apps update their media state and close windows a moment later.
                    // Play and pause wait for the app themselves.
                    if completed
                        && matches!(
                            command,
                            Command::Media(media::Control::Next | media::Control::Previous) | Command::CloseWindow(_)
                        )
                    {
                        std::thread::sleep(Duration::from_millis(300));
                    }
                    ran += 1;
                    needed = Sources::ALL;
                }
            }
            if handled < MAX_BATCH && started.elapsed() < MAX_BATCH_TIME {
                next = queued.pop_front().or_else(|| requests.try_recv().ok());
            }
        }
        if !needed.is_empty() {
            refresh(ran, needed);
        }
    }
}

/// Pressing a toggle repeatedly, or holding a volume key, queues a change per
/// press, and Windows applies some slowly (radios, theme, Night Light). Each of
/// these commands sets a value, so only the latest one matters: an earlier one
/// is skipped when a newer one for the same setting is already waiting.
fn superseded(command: &Command, requests: &Receiver<Request>, queued: &mut VecDeque<Request>) -> bool {
    let Some(target) = setting(command) else {
        return false;
    };
    queued.extend(requests.try_iter());
    queued
        .iter()
        .any(|request| matches!(request, Request::Run(newer) if setting(newer) == Some(target)))
}

/// What a command sets, for commands whose outcome doesn't depend on how many
/// times they run. Media keys and window actions are left out: each press counts.
fn setting(command: &Command) -> Option<(std::mem::Discriminant<Command>, u32)> {
    let pid = match command {
        Command::AppVolume { pid, .. } => *pid,
        Command::NightLight(_)
        | Command::LightMode(_)
        | Command::WifiPower(_)
        | Command::BluetoothPower(_)
        | Command::Volume(_)
        | Command::Mute(_)
        | Command::Output(_) => 0,
        // Play and pause set a state, unlike a play/pause key that flips it.
        Command::Media(media::Control::Play | media::Control::Pause) => 1,
        _ => return None,
    };
    Some((std::mem::discriminant(command), pid))
}

fn read_state(providers: Providers, sources: Sources) -> State {
    let mut state = State::default();
    if sources.has(Sources::APPEARANCE) {
        state.night_light = night_light::read();
        state.color_modes = appearance::read();
    }
    if sources.has(Sources::WIFI) {
        state.wifi = Some(providers.winrt().then(wifi::state).flatten());
    }
    if sources.has(Sources::BLUETOOTH) {
        state.bluetooth = Some(providers.winrt().then(bluetooth::state).flatten());
    }
    if sources.has(Sources::AUDIO) {
        state.audio = Some(providers.com().then(audio::state).flatten());
    }
    if sources.has(Sources::MEDIA) {
        state.media = Some(providers.winrt().then(media::state).flatten());
    }
    if sources.has(Sources::BATTERY) {
        state.battery = Some(battery::state());
    }
    if sources.has(Sources::WINDOWS) {
        state.windows = open_windows::list();
    }
    if sources.has(Sources::MIXER) && providers.com() {
        state.sessions = audio::sessions();
    }
    if sources.has(Sources::OUTPUTS) && providers.com() {
        state.outputs = audio::outputs().unwrap_or_default();
    }
    state
}

pub(crate) fn exe_icon(exe: &str, size: i32) -> Option<IconPixels> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(exe), None).ok()?;
        indexer::load_icon(&item, size)
    }
}

fn row(title: impl Into<String>, subtitle: impl Into<String>, action: Action) -> ResultItem {
    ResultItem::new(Kind::Command, title, subtitle, action)
}

fn open(title: &str, link: &str) -> ResultItem {
    row(title, "Windows Settings", Action::Open(link.into()))
        .glyph(glyph::SETTINGS)
        .verb("Open")
}

/// Whether the query lists open windows instead of searching.
pub fn is_window_query(query: &str) -> bool {
    window_filter(query).is_some()
}

/// Command results for `query`, shown above apps.
pub fn search(query: &str, state: &State) -> Vec<ResultItem> {
    // "w" alone is the start of many queries; only "w " lists windows.
    if let Some(filter) = window_filter(query) {
        return window_items(filter, &state.windows);
    }
    let query = command_query(query);
    if query.is_empty() || query.starts_with(['>', '?']) {
        return Vec::new();
    }
    let mut slots = [""; 4];
    let words = command_words(&query, &mut slots);
    let mut items = Vec::new();
    items.extend(setting_actions(&query, state));
    items.extend(wifi_items(&words, state.wifi.as_ref()));
    items.extend(bluetooth_items(&words, state.bluetooth.as_ref()));
    items.extend(volume_items(&words, state.audio.as_ref()));
    items.extend(media_items(&words, state.media.as_ref()));
    items.extend(power_items(&query));
    items.extend(wm_items(&query));
    items.extend(local_settings_item(&query));
    items.extend(update_item(&query));
    items.extend(quit_item(&query));
    items.extend(time_items(&words));
    for (title, link) in settings::find(&query) {
        let duplicate = items
            .iter()
            .any(|item| matches!(&item.action, Action::Open(l) if l == link));
        if !duplicate {
            items.push(open(title, link));
        }
    }
    items
}

/// Splits `[name, on|off]`. `None` if the query has other words.
fn toggle_target<'a>(words: &[&'a str]) -> Option<(&'a str, Option<bool>)> {
    match words {
        [name] => Some((name, None)),
        [name, "on"] => Some((name, Some(true))),
        [name, "off"] => Some((name, Some(false))),
        _ => None,
    }
}

/// A row for a radio such as Wi-Fi: its state, toggled by Enter.
/// `on` and `detail` come from the state; `None` while it is unknown.
fn radio_item(
    name: &str,
    state: Option<Option<(bool, String)>>,
    target: Option<bool>,
    power: fn(bool) -> Command,
    drill: Drill,
    settings: &str,
) -> ResultItem {
    match state {
        None => row(name, "Checking…", Action::Open(settings.into())).verb("Open"),
        Some(None) => row(
            name,
            format!("This PC has no {name} adapter"),
            Action::Open(settings.into()),
        )
        .verb("Open"),
        Some(Some((on, detail))) => match target {
            Some(target) => {
                let title = format!("Turn {name} {}", if target { "on" } else { "off" });
                let subtitle = if on == target {
                    format!("{name} is already {}", if on { "on" } else { "off" })
                } else if detail.is_empty() {
                    format!("{name} is off")
                } else {
                    detail
                };
                row(title, subtitle, Action::Command(power(target))).verb(if target { "Turn on" } else { "Turn off" })
            }
            None => {
                let word = if on { "On" } else { "Off" };
                let mut item = row(
                    format!("{name} · {word}"),
                    if detail.is_empty() {
                        format!("Tab for {}", drill.title().to_lowercase())
                    } else {
                        format!("{detail} · Tab for {}", drill.title().to_lowercase())
                    },
                    Action::Command(power(!on)),
                )
                .verb(if on { "Turn off" } else { "Turn on" });
                if on {
                    let start = format!("{name} · ").encode_utf16().count() as u32;
                    item.highlights = vec![(start, 2)];
                }
                item.drill = Some(drill);
                item
            }
        },
    }
}

fn wifi_items(words: &[&str], state: Option<&Option<wifi::State>>) -> Vec<ResultItem> {
    let Some((name, target)) = toggle_target(words) else {
        return Vec::new();
    };
    if name.chars().count() < 2 || !WIFI_KEYWORDS.iter().any(|keyword| keyword.starts_with(name)) {
        return Vec::new();
    }
    let state = state.map(|s| {
        s.as_ref().map(|s| {
            let detail = match &s.network {
                Some(network) => format!("Connected to {network}"),
                None if s.on => "Not connected".into(),
                None => String::new(),
            };
            (s.on, detail)
        })
    });
    vec![
        radio_item(
            "Wi-Fi",
            state,
            target,
            Command::WifiPower,
            Drill::WifiNetworks,
            WIFI_SETTINGS,
        )
        .glyph(glyph::WIFI),
        open("Wi-Fi settings", WIFI_SETTINGS),
    ]
}

fn bluetooth_items(words: &[&str], state: Option<&Option<bluetooth::State>>) -> Vec<ResultItem> {
    let Some((name, target)) = toggle_target(words) else {
        return Vec::new();
    };
    if name != "bt" && !(name.len() >= 3 && "bluetooth".starts_with(name)) {
        return Vec::new();
    }
    let state = state.map(|s| {
        s.as_ref().map(|s| {
            let detail = match s.connected.as_slice() {
                _ if !s.on => String::new(),
                [] => "No devices connected".into(),
                [one] => format!("Connected to {one}"),
                [first, rest @ ..] => format!("Connected to {first} and {} more", rest.len()),
            };
            (s.on, detail)
        })
    });
    vec![
        radio_item(
            "Bluetooth",
            state,
            target,
            Command::BluetoothPower,
            Drill::BluetoothDevices,
            BLUETOOTH_SETTINGS,
        )
        .glyph(glyph::BLUETOOTH),
        open("Bluetooth settings", BLUETOOTH_SETTINGS),
    ]
}

fn volume_items(words: &[&str], state: Option<&Option<audio::State>>) -> Vec<ResultItem> {
    let (name, argument) = match words {
        [name] => (*name, None),
        [name, argument] => (*name, Some(*argument)),
        _ => return Vec::new(),
    };
    let Some(Some(audio)) = state else {
        return Vec::new();
    };
    let now = || {
        if audio.muted {
            format!("Muted · {}", audio.device)
        } else {
            format!("Now {}% · {}", audio.volume, audio.device)
        }
    };
    let set = |percent: u32| {
        let percent = percent.min(100);
        row(
            format!("Set volume to {percent}%"),
            now(),
            Action::Command(Command::Volume(percent)),
        )
        .glyph(glyph::VOLUME)
        .verb("Set")
    };
    let mute = |muted: bool| {
        let (title, verb, glyph) = if muted {
            ("Mute", "Mute", glyph::MUTED)
        } else {
            ("Unmute", "Unmute", glyph::VOLUME)
        };
        row(title, now(), Action::Command(Command::Mute(muted)))
            .glyph(glyph)
            .verb(verb)
    };
    match (name, argument) {
        ("mute", None) => return vec![mute(true)],
        ("unmute", None) => return vec![mute(false)],
        _ => {}
    }
    if !(name == "vol" || (name.len() >= 3 && "volume".starts_with(name))) {
        return Vec::new();
    }
    match argument {
        None => {
            let title = if audio.muted {
                "Volume · Muted".to_string()
            } else {
                format!("Volume · {}%", audio.volume)
            };
            let mut item = row(
                title,
                format!("{} · Tab for output devices", audio.device),
                Action::Command(Command::Mute(!audio.muted)),
            )
            .glyph(if audio.muted { glyph::MUTED } else { glyph::VOLUME })
            .verb(if audio.muted { "Unmute" } else { "Mute" });
            item.drill = Some(Drill::AudioOutputs);
            vec![item, open("Sound settings", SOUND_SETTINGS)]
        }
        Some("up") => vec![set(audio.volume.saturating_add(10))],
        Some("down") => vec![set(audio.volume.saturating_sub(10))],
        Some("mute") => vec![mute(true)],
        Some("unmute") => vec![mute(false)],
        Some(value) => {
            let value = value.trim_end_matches('%');
            if let Some(step) = value.strip_prefix('+').and_then(|v| v.parse::<u32>().ok()) {
                vec![set(audio.volume.saturating_add(step))]
            } else if let Some(step) = value.strip_prefix('-').and_then(|v| v.parse::<u32>().ok()) {
                vec![set(audio.volume.saturating_sub(step))]
            } else if let Ok(percent) = value.parse::<u32>() {
                vec![set(percent)]
            } else {
                Vec::new()
            }
        }
    }
}

fn media_items(words: &[&str], state: Option<&Option<media::State>>) -> Vec<ResultItem> {
    let [name] = words else {
        return Vec::new();
    };
    let Some(Some(media)) = state else {
        // Nothing to control. Only "media" and "music" say so.
        return if matches!(*name, "media" | "music") {
            vec![row("Nothing is playing", "", Action::None).glyph(glyph::PLAY).verb("")]
        } else {
            Vec::new()
        };
    };
    // Do not format a track or build a play/pause row for unrelated app names.
    let describe = |parts: [&str; 3]| {
        let mut text = String::with_capacity(parts.iter().map(|s| s.len()).sum::<usize>() + 2 * " · ".len());
        for part in parts.into_iter().filter(|s| !s.is_empty()) {
            if !text.is_empty() {
                text.push_str(" · ");
            }
            text.push_str(part);
        }
        text
    };
    let control = |title: &str, control: Control, glyph: &'static str, verb: &'static str| {
        let track = describe([&media.title, &media.artist, &media.app]);
        row(title, track, Action::Command(Command::Media(control)))
            .glyph(glyph)
            .verb(verb)
    };
    let toggle = || {
        let status = if media.playing { "Playing" } else { "Paused" };
        row(
            if media.title.is_empty() {
                status
            } else {
                media.title.as_str()
            },
            describe([&media.artist, &media.app, status]),
            Action::Command(Command::Media(Control::toggle(media.playing))),
        )
        .glyph(if media.playing { glyph::PAUSE } else { glyph::PLAY })
        .verb(if media.playing { "Pause" } else { "Play" })
    };
    match *name {
        "play" | "resume" | "pause" => vec![toggle()],
        "next" | "skip" => vec![control("Next track", Control::Next, glyph::NEXT, "Next")],
        "previous" | "prev" => vec![control(
            "Previous track",
            Control::Previous,
            glyph::PREVIOUS,
            "Previous",
        )],
        "media" | "music" => vec![
            toggle(),
            control("Next track", Control::Next, glyph::NEXT, "Next"),
            control("Previous track", Control::Previous, glyph::PREVIOUS, "Previous"),
        ],
        _ => Vec::new(),
    }
}

fn power_items(query: &str) -> Vec<ResultItem> {
    let asks_hibernate = query.chars().nth(2).is_some()
        && Power::Hibernate
            .keywords()
            .iter()
            .any(|keyword| keyword.starts_with(query));
    power_items_with_capability(query, asks_hibernate && power::can_hibernate())
}

fn wm_items(query: &str) -> Vec<ResultItem> {
    if query.chars().count() < 3 {
        return Vec::new();
    }
    use leanshell_core::SnapDirection;
    let candidates = [
        (
            "Toggle window tiling",
            "Enable or disable dynamic Master-Stack tiling (Win+T)",
            &["tile", "tiling", "toggle tiling", "window tiling"][..],
            Command::WmToggleTiling,
            "Toggle",
        ),
        (
            "Tile windows now",
            "Arrange open windows on the active monitor",
            &["retile", "arrange windows"][..],
            Command::WmTileNow,
            "Tile",
        ),
        (
            "Task View",
            "Show open windows, virtual desktops, and tiling controls (Win+Tab)",
            &["task view", "taskview", "switch windows", "overview"][..],
            Command::WmTaskView,
            "Open",
        ),
        (
            "Snap window left",
            "Snap the active window to the left half (Win+Left)",
            &["snap left", "left half"][..],
            Command::WmSnap(SnapDirection::Left),
            "Snap",
        ),
        (
            "Snap window right",
            "Snap the active window to the right half (Win+Right)",
            &["snap right", "right half"][..],
            Command::WmSnap(SnapDirection::Right),
            "Snap",
        ),
        (
            "Snap / maximize window",
            "Snap or maximize the active window (Win+Up)",
            &["snap up", "maximize"][..],
            Command::WmSnap(SnapDirection::Up),
            "Snap",
        ),
    ];
    candidates
        .into_iter()
        .filter(|(_, _, keywords, _, _)| keywords.iter().any(|k| k.starts_with(query)))
        .map(|(title, subtitle, _, cmd, verb)| {
            row(title, subtitle, Action::Command(cmd))
                .glyph(glyph::WINDOW)
                .verb(verb)
        })
        .collect()
}

fn power_items_with_capability(query: &str, can_hibernate: bool) -> Vec<ResultItem> {
    if query.chars().count() < 3 {
        return Vec::new();
    }
    Power::ALL
        .into_iter()
        .filter(|p| *p != Power::Hibernate || can_hibernate)
        .filter(|p| p.keywords().iter().any(|keyword| keyword.starts_with(query)))
        .map(|p| {
            let subtitle = if p.needs_confirmation() {
                format!("{} · Press Enter twice", p.description())
            } else {
                p.description().to_string()
            };
            row(p.title(), subtitle, Action::Command(Command::Power(p)))
                .glyph(p.glyph())
                .verb(p.title())
        })
        .collect()
}

/// The legacy search term resolves to this channel's own Settings row.
fn local_settings_item(query: &str) -> Option<ResultItem> {
    let matches = local_settings_prefix(query, crate::channel::NIGHTLY);
    matches.then(|| {
        row(
            format!("{} Settings", crate::channel::NAME),
            "Theme, shortcut, dock and more",
            Action::Command(Command::LeanShellSettings),
        )
        .glyph(glyph::SETTINGS)
        .verb("Open")
    })
}

/// The tray icon is hidden with the taskbar, so the launcher offers Quit too.
fn quit_item(query: &str) -> Option<ResultItem> {
    let matches = quit_prefix(query, crate::channel::NIGHTLY);
    matches.then(|| {
        let title = format!("Quit {}", crate::channel::NAME);
        row(
            &title,
            "Closes the launcher and restores the taskbar",
            Action::Command(Command::Quit),
        )
        .glyph(glyph::CLOSE)
        .verb("Quit")
    })
}

fn update_item(query: &str) -> Option<ResultItem> {
    let matches = query.chars().count() >= 3
        && ["update", "check for updates", "upgrade", "update leanshell"]
            .iter()
            .any(|kw| kw.starts_with(query));
    matches.then(|| {
        row(
            format!("Check for {} Updates", crate::channel::NAME),
            "Download, verify SHA-256, and hot-restart if newer",
            Action::Command(Command::UpdateNow),
        )
        .glyph(glyph::SETTINGS)
        .verb("Update")
    })
}

/// `time`, `date`, `time tokyo`, `time in tokyo` and `tokyo time`.
fn time_items(words: &[&str]) -> Vec<ResultItem> {
    let place = match words {
        ["time"] | ["now"] => {
            let now = time::local();
            return vec![
                row(
                    format!("{} · {}", now.time(), now.short_date()),
                    "Local time · Enter to copy",
                    Action::Copy(now.time()),
                )
                .glyph(glyph::CLOCK)
                .verb("Copy"),
            ];
        }
        ["date"] | ["today"] => {
            let date = time::local().long_date();
            return vec![
                row(date.clone(), "Today · Enter to copy", Action::Copy(date))
                    .glyph(glyph::CALENDAR)
                    .verb("Copy"),
            ];
        }
        ["time", "in", place @ ..] | ["time", place @ ..] => place.join(" "),
        [place @ .., "time"] if !place.is_empty() => place.join(" "),
        _ => return Vec::new(),
    };
    time::find(&place)
        .into_iter()
        .filter_map(|(zone, city)| {
            let clock = time::in_zone(zone)?;
            Some(
                row(
                    format!("{} · {}", clock.time(), clock.short_date()),
                    format!("{city} · {}", clock.difference()),
                    Action::Copy(clock.time()),
                )
                .glyph(glyph::CLOCK)
                .verb("Copy"),
            )
        })
        .collect()
}

fn window_items(filter: &str, windows: &[open_windows::Window]) -> Vec<ResultItem> {
    let mut matcher = WindowMatcher::new(filter);
    windows
        .iter()
        .filter(|w| matcher.matches(&w.title, open_windows::program_name(&w.exe)))
        .take(MAX_WINDOWS)
        .map(|w| {
            let mut item = row(
                w.title.clone(),
                open_windows::program_name(&w.exe),
                Action::Command(Command::FocusWindow(w.id)),
            )
            .glyph(glyph::WINDOW)
            .verb("Switch");
            item.icon = w.icon_key();
            item
        })
        .collect()
}

/// The row shown while a list loads.
pub fn loading(drill: Drill) -> ResultItem {
    let title = match drill {
        Drill::WifiNetworks => "Looking for networks…",
        Drill::BluetoothDevices => "Looking for devices…",
        Drill::AudioOutputs => "Looking for output devices…",
    };
    row(title, "", Action::None).glyph(drill.glyph()).verb("")
}

fn unavailable_list(drill: Drill) -> Vec<ResultItem> {
    let page = match drill {
        Drill::WifiNetworks => WIFI_SETTINGS,
        Drill::BluetoothDevices => BLUETOOTH_SETTINGS,
        Drill::AudioOutputs => SOUND_SETTINGS,
    };
    vec![open(&format!("{} unavailable · Open Settings", drill.title()), page).glyph(drill.glyph())]
}

/// Builds a list that Tab opened. Runs on the worker thread.
fn list_items(drill: Drill, providers: Providers) -> Vec<ResultItem> {
    if !providers.supports(drill) {
        return unavailable_list(drill);
    }
    match drill {
        Drill::WifiNetworks => network_items(Some(&wifi::state()), Some(&wifi::networks())),
        Drill::BluetoothDevices => device_items(bluetooth::state()),
        Drill::AudioOutputs => output_items(audio::outputs()),
    }
}

/// Rows for the Wi-Fi network list. `networks` is `None` while loading.
pub fn network_items(
    state: Option<&Option<wifi::State>>,
    networks: Option<&Result<wifi::Networks, String>>,
) -> Vec<ResultItem> {
    if let Some(Some(state)) = state
        && !state.on
    {
        return vec![
            row(
                "Wi-Fi is off",
                "Turn it on to see networks",
                Action::Command(Command::WifiPower(true)),
            )
            .glyph(glyph::WIFI)
            .verb("Turn on"),
        ];
    }
    let networks = match networks {
        None => return vec![loading(Drill::WifiNetworks)],
        Some(Err(error)) => {
            return vec![
                row("Cannot list networks", error, Action::Open(WIFI_SETTINGS.into()))
                    .glyph(glyph::WIFI)
                    .verb("Open"),
            ];
        }
        Some(Ok(networks)) => networks,
    };
    let mut items: Vec<ResultItem> = networks
        .list
        .iter()
        .map(|network| {
            let mut details = vec![if network.connected {
                "Connected"
            } else if network.profile.is_some() {
                "Saved"
            } else {
                "New"
            }];
            // Without location access, saved networks have no security details.
            if !networks.location_off {
                details.push(if network.secured { "secured" } else { "open" });
            }
            let mut subtitle = details.join(" · ");
            if let Some(signal) = network.signal {
                subtitle.push_str(&format!(" · {signal}% signal"));
            }
            let (action, verb) = match &network.profile {
                _ if network.connected => (Action::Open(WIFI_SETTINGS.into()), "Settings"),
                Some(profile) => (Action::Command(Command::WifiConnect(profile.clone())), "Connect"),
                None => (Action::Open(NETWORK_FLYOUT.into()), "Connect"),
            };
            let glyph = if network.connected {
                glyph::CHECK
            } else if network.secured {
                glyph::LOCK
            } else {
                glyph::OPEN
            };
            row(network.name.clone(), subtitle, action).glyph(glyph).verb(verb)
        })
        .collect();
    if networks.location_off {
        items.push(
            row(
                "Show networks nearby",
                "Windows needs location access to list nearby Wi-Fi networks",
                Action::Open(LOCATION_SETTINGS.into()),
            )
            .glyph(glyph::LOCATION)
            .verb("Open"),
        );
    }
    items
}

/// Paired Bluetooth devices. Windows has no API to connect a paired device,
/// so Enter opens Bluetooth settings.
fn device_items(state: Option<bluetooth::State>) -> Vec<ResultItem> {
    match state {
        None => vec![open("This PC has no Bluetooth adapter", BLUETOOTH_SETTINGS)],
        Some(state) if !state.on => vec![
            row(
                "Bluetooth is off",
                "Turn it on to see devices",
                Action::Command(Command::BluetoothPower(true)),
            )
            .glyph(glyph::BLUETOOTH)
            .verb("Turn on"),
        ],
        Some(_) => {
            let devices = bluetooth::devices();
            if devices.is_empty() {
                return vec![open("No paired devices", BLUETOOTH_SETTINGS)];
            }
            devices
                .into_iter()
                .map(|device| {
                    let (subtitle, glyph) = if device.connected {
                        ("Connected · Enter for Bluetooth settings", glyph::CHECK)
                    } else {
                        ("Paired · Enter for Bluetooth settings", glyph::BLUETOOTH)
                    };
                    row(device.name, subtitle, Action::Open(BLUETOOTH_SETTINGS.into()))
                        .glyph(glyph)
                        .verb("Settings")
                })
                .collect()
        }
    }
}

fn output_items(outputs: Result<Vec<audio::Output>, String>) -> Vec<ResultItem> {
    match outputs {
        Err(error) => vec![open(&format!("Cannot list output devices: {error}"), SOUND_SETTINGS)],
        Ok(outputs) if outputs.is_empty() => vec![open("No output devices", SOUND_SETTINGS)],
        Ok(outputs) => outputs
            .into_iter()
            .map(|output| {
                if output.default {
                    row(output.name, "In use", Action::Open(SOUND_SETTINGS.into()))
                        .glyph(glyph::CHECK)
                        .verb("Settings")
                } else {
                    row(
                        output.name,
                        "Output device",
                        Action::Command(Command::Output(output.id)),
                    )
                    .glyph(glyph::SPEAKER)
                    .verb("Use")
                }
            })
            .collect(),
    }
}

pub fn radio_on_bluetooth() -> bool {
    radio::is_on(windows::Devices::Radios::RadioKind::Bluetooth).unwrap_or(false)
}

fn setting_actions(query: &str, state: &State) -> Vec<ResultItem> {
    let mut items = Vec::new();
    if query.len() >= 3 {
        for keyword in ["night light", "nightlight", "blue light"] {
            let target = if keyword.starts_with(query) {
                state.night_light.map(|on| !on)
            } else if query.strip_prefix(keyword) == Some(" on") {
                state.night_light.map(|_| true)
            } else if query.strip_prefix(keyword) == Some(" off") {
                state.night_light.map(|_| false)
            } else {
                None
            };
            if let (Some(target), Some(on)) = (target, state.night_light) {
                items.push(
                    row(
                        if target {
                            "Turn Night Light on"
                        } else {
                            "Turn Night Light off"
                        },
                        if on { "Night Light is on" } else { "Night Light is off" },
                        Action::Command(Command::NightLight(target)),
                    )
                    .glyph(glyph::SETTINGS),
                );
                break;
            }
        }
        // One toggle: any of these names offers the mode that isn't on now.
        if let Some(modes) = state.color_modes
            && [
                "theme",
                "toggle theme",
                "switch theme",
                "dark mode",
                "light mode",
                "color mode",
                "colour mode",
            ]
            .iter()
            .any(|keyword| keyword.starts_with(query))
        {
            let light = !modes[0];
            let current = match modes {
                [true, true] => "Light mode is on",
                [false, false] => "Dark mode is on",
                _ => "Mixed app and system modes",
            };
            items.push(
                row(
                    if light {
                        "Switch to light mode"
                    } else {
                        "Switch to dark mode"
                    },
                    current,
                    Action::Command(Command::LightMode(light)),
                )
                .glyph(glyph::SETTINGS),
            );
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> State {
        State {
            wifi: Some(Some(wifi::State {
                signal: None,
                on: true,
                network: Some("Home".into()),
            })),
            bluetooth: Some(Some(bluetooth::State {
                on: false,
                connected: Vec::new(),
            })),
            audio: Some(Some(audio::State {
                volume: 43,
                muted: false,
                device: "Speakers".into(),
            })),
            media: Some(Some(media::State {
                title: "Song".into(),
                artist: "Band".into(),
                app: "Spotify".into(),
                playing: true,
            })),
            windows: vec![open_windows::Window {
                id: open_windows::WindowId::fixture(1),
                title: "README.md - runner - Visual Studio Code".into(),
                exe: r"C:\Apps\Code.exe".into(),
            }],
            ..State::default()
        }
    }

    fn titles(query: &str, state: &State) -> Vec<String> {
        search(query, state).into_iter().map(|item| item.title).collect()
    }

    #[test]
    fn partial_device_reads_do_not_replace_unrelated_or_optimistic_state() {
        let mut shown = ready();
        let old = shown.clone();
        let missing = State {
            audio: Some(None),
            media: Some(None),
            ..State::default()
        };
        assert!(!shown.merge(missing.clone(), Sources::AUDIO, true));
        assert!(!shown.merge(missing.clone(), Sources::MEDIA, true));
        assert_eq!(shown, old);
        assert!(shown.merge(missing.clone(), Sources::AUDIO, false));
        assert_eq!(shown.audio, Some(None));
        assert_eq!(shown.windows, old.windows);
        assert_eq!(shown.media, old.media);
        assert!(!shown.merge(missing, Sources::AUDIO, false));
        assert!(shown.merge(old.clone(), Sources::ALL, false));
        assert_eq!(shown, old);
    }

    #[test]
    fn pending_volume_does_not_cross_a_reused_process_id() {
        let mut shown = State {
            sessions: vec![audio::Session {
                pid: 30,
                exe: "editor.exe".into(),
                name: "Editor".into(),
                muted: false,
                volume: 35,
            }],
            ..State::default()
        };
        let mut reply = shown.clone();
        reply.sessions[0].volume = 70;
        assert!(!shown.merge(reply.clone(), Sources::MIXER, true));
        assert_eq!(shown.sessions[0].volume, 35);
        reply.sessions[0].exe = "player.exe".into();
        assert!(shown.merge(reply, Sources::MIXER, true));
        assert_eq!(shown.sessions[0].volume, 70);
    }

    #[test]
    fn large_volume_steps_are_bounded_and_settings_aliases_stay_local() {
        let state = ready();
        for (query, expected) in [("vol +4294967295", 100), ("vol -4294967295", 0), ("vol +3", 46)] {
            assert_eq!(
                search(query, &state)[0].action,
                Action::Command(Command::Volume(expected))
            );
        }
        for query in ["lean shell settings", "LeanShell Settings", "wisp settings"] {
            assert_eq!(
                search(query, &state)[0].action,
                Action::Command(Command::LeanShellSettings)
            );
        }
    }

    #[test]
    fn matches_wifi_keywords_and_on_off() {
        let state = ready();
        assert!(search("w", &state).is_empty());
        assert!(titles("note", &state).is_empty());
        assert!(titles("wifi please", &state).is_empty());
        for query in ["wi", "wifi", "Wi-Fi", "wireless", "wlan"] {
            assert_eq!(titles(query, &state)[0], "Wi-Fi · On", "{query}");
        }
        let off = &search("wifi off", &state)[0];
        assert_eq!(off.title, "Turn Wi-Fi off");
        assert!(matches!(off.action, Action::Command(Command::WifiPower(false))));
    }

    #[test]
    fn radio_rows_toggle_and_drill_into_lists() {
        let on = &search("wifi", &ready())[0];
        assert_eq!(on.subtitle, "Connected to Home · Tab for networks");
        assert_eq!(on.enter_label(), "Turn off");
        assert_eq!(on.drill, Some(Drill::WifiNetworks));
        assert_eq!(on.highlights, vec![(8, 2)]);
        assert_eq!(search("wifi", &State::default())[0].subtitle, "Checking…");
        let bt = &search("bt", &ready())[0];
        assert_eq!(bt.title, "Bluetooth · Off");
        assert!(matches!(bt.action, Action::Command(Command::BluetoothPower(true))));
        assert_eq!(titles("blu", &ready())[0], "Bluetooth · Off");
        assert!(titles("bl", &ready()).is_empty());
    }

    #[test]
    fn sets_volume_and_mutes() {
        let state = ready();
        assert_eq!(titles("vol", &state)[0], "Volume · 43%");
        assert_eq!(titles("vol 40", &state), ["Set volume to 40%"]);
        assert_eq!(titles("volume 140", &state), ["Set volume to 100%"]);
        assert_eq!(titles("vol up", &state), ["Set volume to 53%"]);
        assert_eq!(titles("vol -50", &state), ["Set volume to 0%"]);
        assert_eq!(titles("mute", &state), ["Mute"]);
        assert!(titles("vol loud", &state).is_empty());
    }

    #[test]
    fn controls_media_only_while_something_plays() {
        let state = ready();
        // Play, resume and pause all offer the same toggle as "media".
        assert_eq!(titles("pause", &state), ["Song"]);
        assert_eq!(titles("play", &state), titles("music", &state)[..1]);
        assert_eq!(search("next", &state)[0].subtitle, "Song · Band · Spotify");
        assert_eq!(titles("music", &state)[0], "Song");
        let idle = State {
            media: Some(None),
            ..ready()
        };
        assert!(titles("next", &idle).is_empty());
        assert_eq!(titles("music", &idle), ["Nothing is playing"]);
    }

    #[test]
    fn finds_power_commands_time_and_settings() {
        let state = ready();
        assert_eq!(titles("restart", &state), ["Restart"]);
        assert_eq!(titles("shut", &state), ["Shut down"]);
        assert!(titles("re", &state).is_empty());
        let quit = format!("Quit {}", crate::channel::NAME);
        assert_eq!(titles("quit", &state), [quit.as_str()]);
        let exit_query = format!("exit {}", &crate::channel::NAME.to_lowercase()[..2]);
        assert_eq!(titles(&exit_query, &state), [quit.as_str()]);
        let settings = format!("{} Settings", crate::channel::NAME);
        let name_lower = crate::channel::NAME.to_lowercase();
        let name_prefix = &name_lower[..3.min(name_lower.len())];
        for query in [
            name_lower.as_str(),
            name_prefix,
            &format!("{name_lower} settings"),
            &format!("{name_lower} set"),
            "settings",
            "sett",
            "preferences",
        ] {
            assert!(titles(query, &state).contains(&settings), "{query}");
        }
        assert!(!titles("se", &state).contains(&settings));
        assert!(!titles("wifi", &state).contains(&settings));
        assert_eq!(search("lock", &state)[0].subtitle, "Locks the PC");
        assert_eq!(
            search("restart", &state)[0].subtitle,
            "Restarts the PC · Press Enter twice"
        );
        assert!(search("time", &state)[0].title.contains(" · "));
        assert_eq!(search("time tokyo", &state)[0].glyph, Some(glyph::CLOCK));
        assert!(search("time tokyo", &state)[0].subtitle.starts_with("Tokyo · "));
        assert!(search("time vienna", &state)[0].subtitle.starts_with("Vienna · "));
        assert_eq!(titles("display", &state), ["Display"]);
        // The Bluetooth command already links to its settings page, so the
        // matching Settings page is not listed again.
        assert_eq!(titles("bluetooth", &state), ["Bluetooth · Off", "Bluetooth settings"]);
    }

    #[test]
    fn hibernate_keywords_only_match_when_capable() {
        for query in ["hib", "hiber", "hibernate", "hibernation"] {
            let items = power_items_with_capability(query, true);
            assert_eq!(items.len(), 1, "{query}");
            assert_eq!(items[0].title, "Hibernate");
            assert_eq!(items[0].subtitle, "Saves your session and turns off the PC");
            assert!(matches!(
                items[0].action,
                Action::Command(Command::Power(Power::Hibernate))
            ));
            assert!(!Command::Power(Power::Hibernate).stays_open());
            assert!(power_items_with_capability(query, false).is_empty(), "{query}");
        }
        assert!(power_items_with_capability("hi", true).is_empty());
        assert!(power_items_with_capability("hibernate please", true).is_empty());
        assert_eq!(power_items_with_capability("sleep", false)[0].title, "Sleep");
        assert!(!Power::Hibernate.needs_confirmation());
        assert!(Power::ShutDown.needs_confirmation());
        assert!(Power::Restart.needs_confirmation());
    }

    #[test]
    fn lists_windows_after_w() {
        let state = ready();
        assert!(is_window_query("w code"));
        assert!(!is_window_query("wifi"));
        let items = search("w code", &state);
        assert_eq!(items[0].subtitle, "Code");
        assert_eq!(items[0].icon.as_deref(), Some(r"exe:c:\apps\code.exe"));
        assert!(search("w zzz", &state).is_empty());
        assert_eq!(search("w ", &state).len(), 1);
    }

    #[test]
    fn network_rows_connect_saved_networks() {
        let state = ready();
        let networks = Ok(wifi::Networks {
            list: vec![
                wifi::Network {
                    name: "Home".into(),
                    profile: Some("Home".into()),
                    connected: true,
                    secured: true,
                    signal: Some(80),
                },
                wifi::Network {
                    name: "Office".into(),
                    profile: Some("Office".into()),
                    connected: false,
                    secured: true,
                    signal: None,
                },
            ],
            location_off: true,
        });
        let items = network_items(state.wifi.as_ref(), Some(&networks));
        assert_eq!(items[0].subtitle, "Connected · 80% signal");
        assert_eq!(items[1].subtitle, "Saved");
        assert!(matches!(&items[1].action, Action::Command(Command::WifiConnect(p)) if p == "Office"));
        assert_eq!(items.last().unwrap().title, "Show networks nearby");
        assert_eq!(
            network_items(state.wifi.as_ref(), None)[0].title,
            "Looking for networks…"
        );
    }
}

#[cfg(test)]
mod system_action_tests {
    use super::*;
    #[test]
    fn night_light_keeps_settings_and_hides_unreadable_toggle() {
        let mut state = State::default();
        assert!(
            search("night light", &state)
                .iter()
                .all(|i| !matches!(i.action, Action::Command(Command::NightLight(_))))
        );
        assert!(
            search("night light", &state)
                .iter()
                .any(|i| matches!(&i.action, Action::Open(uri) if uri == "ms-settings:nightlight"))
        );
        for on in [false, true] {
            state.night_light = Some(on);
            let rows = search("night light", &state);
            assert_eq!(
                rows[0].title,
                if on {
                    "Turn Night Light off"
                } else {
                    "Turn Night Light on"
                }
            );
            assert!(matches!(rows[0].action, Action::Command(Command::NightLight(target)) if target != on));
            assert!(matches!(
                search("night light off", &state)[0].action,
                Action::Command(Command::NightLight(false))
            ));
        }
        assert!(
            search("night light nonsense", &state)
                .iter()
                .all(|i| !matches!(i.action, Action::Command(Command::NightLight(_))))
        );
    }
    #[test]
    fn reopened_or_reloaded_device_lists_never_accept_old_replies() {
        let (tx, rx) = channel();
        let mut commands = Commands::new(tx);
        let mut start = |drill| {
            assert!(commands.start_list(drill).is_none());
            let Request::List(ticket) = rx.try_recv().unwrap() else {
                panic!("not a list")
            };
            ticket
        };
        let first = start(Drill::AudioOutputs);
        assert_eq!(first.current(), Some(Drill::AudioOutputs));
        let other = start(Drill::BluetoothDevices);
        let again = start(Drill::AudioOutputs);
        let reload = start(Drill::AudioOutputs);
        for ticket in [first, other, again] {
            assert_eq!(ticket.current(), None);
        }
        assert_eq!(reload.current(), Some(Drill::AudioOutputs));
        commands.cancel_list();
        assert_eq!(reload.current(), None);
        drop(rx);
        assert!(!commands.run(Command::Mute(true)));
        let fallback = commands.start_list(Drill::AudioOutputs).unwrap();
        assert!(matches!(&fallback[0].action, Action::Open(page) if page==SOUND_SETTINGS));
    }

    #[test]
    fn pending_surface_reads_cannot_displace_a_full_refresh() {
        let (tx, rx) = channel();
        let commands = Commands::new(tx);
        commands.refresh_for(Sources::default());
        assert!(rx.try_recv().is_err());
        commands.refresh_for(Sources::AUDIO);
        commands.refresh();
        commands.refresh_for(Sources::WIFI);
        let Request::Refresh(pending) = rx.try_recv().unwrap() else {
            panic!("missing combined refresh")
        };
        assert_eq!(pending.take(), Sources::ALL);
        assert!(rx.try_recv().is_err());
        commands.refresh_for(Sources::MIXER);
        let Request::Refresh(pending) = rx.try_recv().unwrap() else {
            panic!("missing next refresh")
        };
        assert_eq!(pending.take(), Sources::MIXER);
    }

    #[test]
    fn refresh_bursts_collapse_but_actions_and_later_refreshes_are_preserved() {
        let (tx, rx) = channel();
        let commands = Commands::new(tx);
        for _ in 0..1024 {
            commands.refresh();
        }
        assert!(commands.run(Command::Volume(10)));
        assert!(commands.run(Command::Volume(20)));
        let Request::Refresh(pending) = rx.try_recv().unwrap() else {
            panic!("missing refresh")
        };
        assert!(matches!(rx.try_recv(), Ok(Request::Run(Command::Volume(10)))));
        assert!(matches!(rx.try_recv(), Ok(Request::Run(Command::Volume(20)))));
        assert!(rx.try_recv().is_err());
        assert_eq!(pending.take(), Sources::ALL);
        commands.refresh();
        assert!(matches!(rx.try_recv(), Ok(Request::Refresh(_))));
    }

    #[test]
    fn only_the_latest_toggle_of_a_kind_runs() {
        let (send, requests) = channel();
        let mut queued = VecDeque::new();
        send.send(Request::Run(Command::NightLight(true))).unwrap();
        send.send(Request::Run(Command::LightMode(true))).unwrap();
        // A newer theme request is waiting: skip this one.
        assert!(superseded(&Command::LightMode(false), &requests, &mut queued));
        // The waiting requests stay queued, in order.
        assert_eq!(queued.len(), 2);
        let Some(Request::Run(Command::NightLight(_))) = queued.pop_front() else {
            panic!("order changed")
        };
        assert!(!superseded(&Command::NightLight(true), &requests, &mut queued));
        queued.pop_front();
        assert!(!superseded(&Command::LightMode(true), &requests, &mut queued));
        // Radios, volume and mute: the latest press wins too.
        queued.clear();
        send.send(Request::Run(Command::BluetoothPower(false))).unwrap();
        assert!(superseded(&Command::BluetoothPower(true), &requests, &mut queued));
        assert!(!superseded(&Command::WifiPower(true), &requests, &mut queued));
        // Per-app volume only replaces the same app.
        queued.clear();
        send.send(Request::Run(Command::AppVolume { pid: 7, percent: 30 }))
            .unwrap();
        assert!(!superseded(
            &Command::AppVolume { pid: 8, percent: 50 },
            &requests,
            &mut queued
        ));
        assert!(superseded(
            &Command::AppVolume { pid: 7, percent: 50 },
            &requests,
            &mut queued
        ));
        // Play and pause replace each other; track skips count every press.
        queued.clear();
        send.send(Request::Run(Command::Media(media::Control::Pause))).unwrap();
        assert!(superseded(
            &Command::Media(media::Control::Play),
            &requests,
            &mut queued
        ));
        queued.clear();
        send.send(Request::Run(Command::Media(media::Control::Next))).unwrap();
        assert!(!superseded(
            &Command::Media(media::Control::Next),
            &requests,
            &mut queued
        ));
    }
    #[test]
    fn color_mode_is_one_toggle_under_every_name() {
        for (modes, light, subtitle) in [
            ([true, true], false, "Light mode is on"),
            ([false, false], true, "Dark mode is on"),
            ([true, false], false, "Mixed app and system modes"),
        ] {
            let state = State {
                color_modes: Some(modes),
                ..State::default()
            };
            for query in ["theme", "dark", "dark mode", "light mode", "toggle theme"] {
                let rows: Vec<_> = search(query, &state)
                    .into_iter()
                    .filter(|i| matches!(i.action, Action::Command(Command::LightMode(_))))
                    .collect();
                assert_eq!(rows.len(), 1, "{query}");
                assert!(matches!(rows[0].action, Action::Command(Command::LightMode(target)) if target == light));
                assert_eq!(rows[0].subtitle, subtitle);
            }
        }
    }
}
