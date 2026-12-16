//! Pure core crate for LeanShell.
//!
//! Contains data models, configuration, search grammar, launch history, and calculator logic.
//! Strictly decoupled from Win32 platform types and UI drawing libraries.

pub mod app_lookup;
pub mod calc;
pub mod calendar;
pub mod catalogue;
pub mod command;
pub mod config;
pub mod dock;
pub mod editor;
pub mod file_search;
pub mod glyphs;
pub mod history;
pub mod hook;
pub mod hosts;
pub mod icons;
pub mod model;
pub mod preview;
pub mod reaper;
pub mod search;
pub mod startup_cmd;
pub mod updater;
pub mod viewport;
pub mod wm;

pub use calc::{evaluate as eval_calc, format as format_calc};
pub use command::{MediaControl, PowerAction, SystemCommand};
pub use config::{Backdrop, Config, DisplayMode, PanelEdge, Position, ShellMode, Theme, WindowListMode};
pub use history::History;
pub use hook::{HookDecision, ShellChord, WinKeyTracker};
pub use hosts::{DEFAULT_NEUTERED_HOSTS, IFEO_NOOP_DEBUGGER, RestoreIfeoAction};
pub use model::{AppEntry, Desktops, FileHit, IconPixels, Pin, TrayIcon, TrayKey};
pub use reaper::{ExplorerReapState, ExplorerWindowKind, ReapDecision};
pub use search::{Action, Drill, FileScope, Kind, ResultItem, Searcher};
pub use wm::{SnapAction, SnapDirection, SnapZone, SwitcherHit, SwitcherLayout, WmRect};
