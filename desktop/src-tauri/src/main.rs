//! The windows and the tray of the desktop app (ADR-0010). What the app knows and does is in `opentag-desktop-core`; this
//! program draws its [`State`](opentag_desktop_core::State) and hands on what the person asks for. It keeps no file, starts no
//! program and opens no connection itself (`tests/thin_shell.rs`).
//!
//! - The launcher is a page of the app (`launcher/`). It has three commands ([`commands`]) and nothing else of Tauri.
//! - The web UI of an engine is in a window of its own ([`windows`]). It is a page of that engine, so it has no command at all.
//! - A window exists only while somebody looks at it. An app in the tray has none.
//!
//! No window is made on the main thread and nothing there waits: on Windows a window that is made in an event handler never
//! appears.

// no console window beside the app
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod selftest;
mod shell;
mod tray;
mod windows;

use std::{env, process};

use opentag_desktop_core::instance::{claim, Claim};
use opentag_desktop_core::secrets::Keychain;
use opentag_desktop_core::{Paths, MINIMIZED};
use shell::{Shell, Start};
use tauri::RunEvent;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let start = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [selftest::FLAG, report] => selftest::start(report.into()).map(Some),
        _ => normal(args.iter().any(|arg| arg == MINIMIZED)),
    };
    let start = match start {
        Ok(Some(start)) => start,
        Ok(None) => return,
        Err(why) => {
            eprintln!("opentag: {why}");
            process::exit(1);
        }
    };
    tauri::Builder::default()
        .setup(move |tauri| {
            shell::set_up(tauri, start);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![commands::state, commands::act, commands::open])
        .build(tauri::generate_context!())
        .expect("the desktop app cannot start")
        .run(|handle, event| match event {
            RunEvent::ExitRequested { code: None, api, .. } => {
                // the last window was closed
                api.prevent_exit();
                handle.shell().last_window_closed();
            }
            RunEvent::WindowEvent { label, event: tauri::WindowEvent::Destroyed, .. } => handle.shell().closed(&label),
            _ => {}
        });
}

/// A start by a person or at login; none when the app runs already. That is known before anything of the desktop is loaded, so a
/// second start is over at once.
fn normal(minimized: bool) -> Result<Option<Start>, String> {
    let paths = Paths::of_this_person()?;
    let front = match claim(&paths.config, !minimized).map_err(|e| e.to_string())? {
        Claim::First(first) => first.listen(),
        Claim::Later => return Ok(None),
    };
    Ok(Some(Start { paths, secrets: Box::new(Keychain), front, minimized, begun: Box::new(|_| ()) }))
}

/// The shell of this app, from wherever there is a handle.
trait HasShell {
    fn shell(&self) -> &Shell;
}

impl<M: tauri::Manager<tauri::Wry>> HasShell for M {
    fn shell(&self) -> &Shell {
        self.state::<Shell>().inner()
    }
}
