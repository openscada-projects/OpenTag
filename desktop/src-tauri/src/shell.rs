//! What holds the windows, the tray and the app together.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;

use opentag_desktop_core::instance::Front;
use opentag_desktop_core::secrets::Secrets;
use opentag_desktop_core::{Action, App, Paths, State};
use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::tray::Tray;
use crate::windows::Windows;
use crate::HasShell;

pub struct Shell {
    pub app: App,
    pub windows: Windows,
    handle: AppHandle,
    /// None on a desktop without a place for it.
    tray: OnceLock<Tray>,
    /// What went wrong when nobody looked: asked for in the tray, or at the start.
    problem: Mutex<Option<String>>,
    /// Somebody will draw soon, and will draw what is new by then.
    drawing: AtomicBool,
    quitting: AtomicBool,
}

/// What the launcher draws.
#[derive(Clone, Serialize)]
pub struct Drawn {
    #[serde(flatten)]
    state: State,
    /// There is a tray in which the app can go on without a window.
    tray: bool,
    problem: Option<String>,
}

/// How the app is started.
pub struct Start {
    pub paths: Paths,
    pub secrets: Box<dyn Secrets>,
    pub front: Front,
    pub minimized: bool,
    /// Called when everything is there.
    pub begun: Box<dyn FnOnce(AppHandle) + Send>,
}

pub fn set_up(tauri: &mut tauri::App, start: Start) {
    let Start { paths, secrets, front, minimized, begun } = start;
    let handle = tauri.handle().clone();
    let draws = handle.clone();
    let app = App::new(paths, secrets, move || {
        // the first changes may come before there is a shell; the launcher asks for the state when it is there
        if let Some(shell) = draws.try_state::<Shell>() {
            shell.draw();
        }
    });
    tauri.manage(Shell {
        app: app.clone(),
        windows: Windows::new(handle.clone()),
        handle: handle.clone(),
        tray: OnceLock::new(),
        problem: Mutex::default(),
        drawing: AtomicBool::new(false),
        quitting: AtomicBool::new(false),
    });
    let shell = handle.shell();
    match Tray::new(&handle, &app.state()) {
        Ok(tray) => drop(shell.tray.set(tray)),
        Err(e) => eprintln!("opentag: no tray icon: {e}"),
    }
    let shown = handle.clone();
    let asked = front.show_with(move || {
        let shell = shown.shell();
        let here = !shell.quitting.load(Ordering::SeqCst);
        if here {
            shell.windows.show_launcher();
        }
        here
    });
    // without a tray there would be nothing to bring a window back with
    let minimized = minimized && !asked && shell.tray.get().is_some();
    if !minimized {
        shell.windows.show_launcher();
    }
    if let Some(last) = app.begin(minimized) {
        shell.in_background(move |shell| shell.open(&last));
    }
    begun(handle.clone());
}

impl Shell {
    pub fn drawn(&self) -> Drawn {
        let problem = self.problem().clone();
        Drawn { state: self.app.state(), tray: self.tray.get().is_some(), problem }
    }

    fn problem(&self) -> MutexGuard<'_, Option<String>> {
        self.problem.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Draw the state everywhere, soon. It may be called from any thread, as often as somebody likes.
    pub fn draw(&self) {
        if self.drawing.swap(true, Ordering::SeqCst) {
            return;
        }
        let handle = self.handle.clone();
        let _ = self.handle.run_on_main_thread(move || {
            let shell = handle.shell();
            shell.drawing.store(false, Ordering::SeqCst); // what changes from here on is drawn again
            let drawn = shell.drawn();
            if let Some(tray) = shell.tray.get() {
                tray.draw(&drawn.state);
            }
            shell.windows.draw_launcher(&drawn);
        });
    }

    /// Do what the launcher asks for, and close the windows of an engine that is deleted.
    pub fn act(&self, action: Action) -> Result<Option<String>, String> {
        self.problem().take();
        let deleted = if let Action::Delete { id } = &action { Some(id.clone()) } else { None };
        let answer = self.app.act(action)?;
        if let Some(id) = deleted {
            self.windows.close_engine(&id);
        }
        Ok(answer)
    }

    /// Show the web UI of an engine. It waits for an engine that starts.
    pub fn open(&self, id: &str) -> Result<(), String> {
        self.problem().take();
        self.windows.show_engine(self.app.open(id)?)
    }

    /// Do something that may take long, for the tray and at the start. When it fails the launcher comes up and says so.
    pub fn in_background(&self, what: impl FnOnce(&Shell) -> Result<(), String> + Send + 'static) {
        let handle = self.handle.clone();
        thread::spawn(move || {
            let shell = handle.shell();
            if let Err(problem) = what(shell) {
                *shell.problem() = Some(problem);
                shell.windows.show_launcher();
                shell.draw();
            }
        });
    }

    pub fn closed(&self, label: &str) {
        self.windows.closed(label);
    }

    /// The app goes on in the tray if the person wants that, and ends otherwise.
    pub fn last_window_closed(&self) {
        let stays = self.tray.get().is_some() && self.app.state().settings.keep_in_tray;
        if !stays {
            self.quit();
        }
    }

    /// Everything disappears at once; the program ends when its engine has.
    pub fn quit(&self) {
        if self.quitting.swap(true, Ordering::SeqCst) {
            return;
        }
        self.windows.close_all();
        if let Some(tray) = self.tray.get() {
            tray.hide();
        }
        let handle = self.handle.clone();
        thread::spawn(move || {
            handle.shell().app.quit();
            handle.exit(0);
        });
    }
}
