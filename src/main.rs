// Keep a console for debug logs. Release builds run without a console.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod calc;
mod channel;
mod commands;
mod config;
#[cfg(test)]
#[allow(dead_code)]
mod config_write;
#[allow(dead_code)]
mod deferred;
mod desktop;
mod dock;
mod drag;
mod ease;
mod editor;
mod files;
mod history;
mod hotkey;
mod indexer;
// Settings also uses package-manager detection and update instructions.
#[allow(dead_code)]
mod install;
mod launch;
mod messages;
mod morph;
mod panic_log;
mod preview;
mod render;
mod screens;
mod search;
mod startup;
mod surface;
mod system;
mod taskbar;
mod theme;
mod tray;
mod tray_host;
#[allow(dead_code)]
#[path = "../settings/src/update.rs"]
mod update;
mod util;
mod wm;

fn main() -> std::process::ExitCode {
    use leanshell_core::preview::{Startup, startup};
    use std::process::ExitCode;

    // This match must precede logging, instance detection, CLI actions and shell startup.
    match startup(std::env::args_os().skip(1)) {
        Startup::Normal => {
            normal_startup();
            ExitCode::SUCCESS
        }
        Startup::Preview => match preview::run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                util::error_box(&format!("LeanShell preview could not start:\n{}", error.message()));
                ExitCode::FAILURE
            }
        },
        Startup::InvalidPreview => {
            eprintln!("Run leanshell.exe --preview by itself. No action was taken.");
            ExitCode::from(2)
        }
    }
}

fn normal_startup() {
    panic_log::install();
    if taskbar::dispatch_cli() {
        return;
    }
    if let Err(e) = app::run() {
        eprintln!("LeanShell startup error: {:?}", e);
        util::error_box(&format!("LeanShell could not start:\n{}", e.message()));
    }
}
