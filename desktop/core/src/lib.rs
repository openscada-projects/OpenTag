//! The desktop app without its windows (ADR-0010): the engines the person saved, the engine that comes with the app, and the
//! settings. `src-tauri` draws it; everything that can be decided or tested without a display is here.
//!
//! - [`App::state`] is everything there is to draw. It is a copy, and taking it waits for nothing.
//! - [`App::act`] does what the person asked for. It returns when that is done or refused; what takes longer (an engine that
//!   starts, engines that are asked how they are) goes on in the background.
//! - After each change `changed` is called, on any thread: then there is a new state.

pub mod check;
pub mod engine;
pub mod instance;
mod nodes;
mod platform;
pub mod secrets;
mod settings;
mod store;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::{env, thread};

use opentag_shared::sync::lock;
use serde::{Deserialize, Serialize};
use url::Url;

use check::{Check, Checker, Health};
use engine::{Engine, Status};
pub use nodes::NodeInput;
use nodes::{Node, Nodes};
pub use platform::MINIMIZED;
use secrets::Secrets;
use settings::Settings;
pub use settings::Switches;
use store::Store;

/// The id of the engine that comes with the app, where the others have the id of their entry.
pub const BUNDLED: &str = "bundled";
/// The program of the bundled engine, beside the app. It is not called `opentag-engine`: the engine's own package puts that in
/// the same folder, and both can be installed on one computer.
pub const ENGINE_PROGRAM: &str = "opentag-desktop-engine";
/// Names another program for the bundled engine, for development.
const ENGINE_ENV: &str = "OPENTAG_DESKTOP_ENGINE_BIN";
/// How many engines are asked at a time how they are.
const CHECKERS: usize = 8;

pub(crate) type Changed = Arc<dyn Fn() + Send + Sync>;

/// Where the app keeps what, and which engine it brings.
#[derive(Debug, Clone)]
pub struct Paths {
    /// The settings of the app.
    pub config: PathBuf,
    /// Its data, among them the folder of the bundled engine.
    pub data: PathBuf,
    /// The folder in which programs keep their settings (`~/.config`).
    pub config_home: PathBuf,
    /// The program of the bundled engine; none when the app was installed without.
    pub engine: Option<PathBuf>,
}

/// The name of the app in the folders of the system and in its keychain. Under another one it would find nothing again.
pub const IDENTIFIER: &str = "org.opentag.desktop";

impl Paths {
    /// The folders of the person who is logged in, and the engine that came with this program.
    pub fn of_this_person() -> Result<Self, String> {
        let known =
            |folder: Option<PathBuf>| folder.ok_or("the folders of this person are not known (HOME is not set?)");
        let config_home = known(dirs::config_dir())?;
        let data = known(dirs::data_local_dir())?.join(IDENTIFIER);
        Ok(Self { config: config_home.join(IDENTIFIER), data, config_home, engine: bundled_program() })
    }
}

/// The engine beside this program, where the installers put it.
fn bundled_program() -> Option<PathBuf> {
    let beside =
        || Some(env::current_exe().ok()?.with_file_name(format!("{ENGINE_PROGRAM}{}", env::consts::EXE_SUFFIX)));
    env::var_os(ENGINE_ENV).map(PathBuf::from).or_else(beside).filter(|program| program.is_file())
}

/// Everything there is to draw.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct State {
    pub version: &'static str,
    /// None when the app was installed without one.
    pub engine: Option<Status>,
    pub nodes: Vec<NodeState>,
    pub settings: SettingsState,
    /// What the person should know about the start of the app.
    pub notices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NodeState {
    #[serde(flatten)]
    pub check: Check,
    pub id: String,
    pub name: String,
    pub address: String,
    pub has_token: bool,
    /// Its token travels over the network without encryption.
    pub cleartext: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SettingsState {
    pub keep_in_tray: bool,
    pub start_engine_on_launch: bool,
    pub open_last_on_launch: bool,
    /// None while the system was not asked yet.
    pub start_at_login: Option<bool>,
    /// The engine that was opened last, if there still is one.
    pub last: Option<Last>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Last {
    pub id: String,
    pub name: String,
}

/// What a person can ask for.
#[derive(Debug, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Action {
    StartEngine,
    StopEngine,
    /// Ask an engine how it is, or all of them.
    Check {
        id: Option<String>,
    },
    Save {
        node: NodeInput,
    },
    Delete {
        id: String,
    },
    Set {
        switches: Switches,
    },
    StartAtLogin {
        wanted: bool,
    },
}

/// The web UI of an engine, to be shown in a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub id: String,
    pub title: String,
    /// `http(s)://host[:port]`. The window stays there, and the token is for nobody else.
    pub origin: String,
    pub token: Option<String>,
}

impl Page {
    pub fn url(&self) -> String {
        format!("{}/ui/", self.origin)
    }
}

/// The app. A copy is the same app.
#[derive(Clone)]
pub struct App(Arc<Inner>);

struct Inner {
    paths: Paths,
    nodes: Nodes,
    settings: Arc<Store<Settings>>,
    engine: Option<Engine>,
    checker: Checker,
    checks: Mutex<HashMap<String, Check>>,
    start_at_login: Mutex<Option<bool>>,
    notices: Mutex<Vec<String>>,
    changed: Changed,
}

impl App {
    pub fn new(paths: Paths, secrets: Box<dyn Secrets>, changed: impl Fn() + Send + Sync + 'static) -> Self {
        let changed: Changed = Arc::new(changed);
        let first = Settings::default;
        let (settings, settings_notice) = Store::open(paths.config.join("settings.json"), first(), first());
        let settings = Arc::new(settings);
        let (nodes, nodes_notice) = Nodes::open(paths.config.join("profiles.json"), secrets, paths.engine.is_none());
        let mut notices: Vec<_> = [settings_notice, nodes_notice].into_iter().flatten().collect();
        let engine = paths.engine.clone().and_then(|program| {
            let engine = Engine::new(program, paths.data.join("engine"), settings.clone(), changed.clone());
            engine.map_err(|e| notices.push(e)).ok()
        });
        let app = Self(Arc::new(Inner {
            paths,
            nodes,
            settings,
            engine,
            checker: Checker::default(),
            checks: Mutex::default(),
            start_at_login: Mutex::new(None),
            notices: Mutex::new(notices),
            changed,
        }));
        // both may take a while, and the window does not wait for them
        let inner = app.0.clone();
        thread::spawn(move || {
            inner.look_at_login();
            inner.nodes.forget_bundled();
        });
        app
    }

    pub fn state(&self) -> State {
        self.0.state()
    }

    /// Do what the person asked for. The answer is something they should know, or why it was not done. It may wait for the
    /// keychain and the disk, so it is not for the thread that draws.
    pub fn act(&self, action: Action) -> Result<Option<String>, String> {
        let inner = &self.0;
        let answer = match action {
            Action::StartEngine => inner.engine().map(|engine| engine.start()).map(|()| None),
            Action::StopEngine => inner.engine().map(|engine| engine.stop()).map(|()| None),
            Action::Check { id } => return self.check(id.as_deref()).map(|()| None),
            Action::Save { node } => {
                let saved = inner.nodes.save(&node);
                // what was found out before may be about another address or token
                if let Some(id) = &node.id {
                    lock(&inner.checks).remove(id);
                }
                saved
            }
            Action::Delete { id } => inner.nodes.delete(&id),
            Action::Set { switches } => {
                let mut settings = inner.settings.edit();
                settings.set(&switches);
                settings.save().map(|()| None)
            }
            Action::StartAtLogin { wanted } => {
                let done = platform::set_start_at_login(&inner.paths.config_home, wanted);
                inner.look_at_login();
                done.map(|()| None)
            }
        };
        (inner.changed)();
        answer
    }

    /// Ask one engine or all of them in the background.
    fn check(&self, id: Option<&str>) -> Result<(), String> {
        let nodes = match id {
            Some(id) => vec![self.0.nodes.get(id)?],
            None => self.0.nodes.all(),
        };
        let threads = nodes.len().min(CHECKERS);
        let nodes = Arc::new(Mutex::new(nodes.into_iter()));
        for _ in 0..threads {
            let (inner, nodes) = (self.0.clone(), nodes.clone());
            thread::spawn(move || {
                // a function of its own, so that the lock is free while an engine is asked
                let next = || lock(&nodes).next();
                while let Some(node) = next() {
                    inner.check(&node);
                }
            });
        }
        Ok(())
    }

    /// The page of an engine. It starts the bundled one if it does not run and waits until it is ready, so this can take long.
    /// Another engine is asked first: without an answer there is no page, only an empty window with nothing to click.
    pub fn open(&self, id: &str) -> Result<Page, String> {
        let page = if id == BUNDLED {
            let engine = self.0.engine()?;
            Page {
                id: id.to_owned(),
                title: "This computer".to_owned(),
                origin: engine.address()?,
                token: Some(engine.secret.clone()),
            }
        } else {
            let node = self.0.nodes.get(id)?;
            let check = self.0.check(&node);
            if check.health == Health::Down {
                return Err(format!("{}: {}", node.name, check.text));
            }
            // without its token the web UI opens all the same and asks for one
            let token = self.0.nodes.token(&node).unwrap_or_default();
            Page { id: node.id, title: node.name, origin: node.base_url, token }
        };
        let mut settings = self.0.settings.edit();
        settings.last_profile = Some(page.id.clone());
        let saved = settings.save(); // if it fails, the last one is another one the next time
        drop(settings);
        if saved.is_ok() {
            (self.0.changed)();
        }
        Ok(page)
    }

    /// Begin what the person wants to happen with the app. The answer is the engine to open.
    pub fn begin(&self, minimized: bool) -> Option<String> {
        let settings = self.0.settings.get();
        if let Some(engine) = self.0.engine.as_ref().filter(|_| settings.start_engine_on_launch) {
            engine.start();
        }
        // at login nobody asked for a window
        let last = self.0.last(&settings).filter(|_| settings.open_last_on_launch && !minimized);
        last.map(|last| last.id)
    }

    /// Show a page that is not an engine's in the browser of the person. It may take as long as the browser runs.
    pub fn browse(&self, address: &str) -> Result<(), String> {
        let url = Url::parse(address).map_err(|e| format!("{address}: {e}"))?;
        // an engine names it, so nothing that starts another program than a browser
        if url.scheme() != "https" {
            return Err(format!("{address} is not opened: only https addresses are."));
        }
        match platform::browse(url.as_str()) {
            Ok(true) => Ok(()),
            Ok(false) => Err(format!("{address} cannot be opened in a browser.")),
            Err(e) => Err(format!("{address} cannot be opened in a browser: {e}")),
        }
    }

    /// Stop what the app started, and wait for that.
    pub fn quit(&self) {
        if let Some(engine) = &self.0.engine {
            engine.quit();
        }
    }
}

impl Inner {
    fn state(&self) -> State {
        let settings = self.settings.get();
        let checks = lock(&self.checks);
        let drawn = |node: Node| NodeState {
            check: checks.get(&node.id).cloned().unwrap_or(Check { health: Health::Unknown, text: String::new() }),
            has_token: node.has_token(),
            cleartext: node.has_token() && node.cleartext(),
            id: node.id,
            name: node.name,
            address: node.base_url,
        };
        State {
            version: env!("CARGO_PKG_VERSION"),
            engine: self.engine.as_ref().map(Engine::status),
            nodes: self.nodes.all().into_iter().map(drawn).collect(),
            settings: SettingsState {
                keep_in_tray: settings.keep_in_tray,
                start_engine_on_launch: settings.start_engine_on_launch,
                open_last_on_launch: settings.open_last_on_launch,
                start_at_login: *lock(&self.start_at_login),
                last: self.last(&settings),
            },
            notices: lock(&self.notices).clone(),
        }
    }

    fn engine(&self) -> Result<&Engine, String> {
        self.engine.as_ref().ok_or_else(|| "This installation brings no engine.".to_owned())
    }

    fn last(&self, settings: &Settings) -> Option<Last> {
        let id = settings.last_profile.clone()?;
        let name = match &self.engine {
            Some(_) if id == BUNDLED => "This computer".to_owned(),
            _ => self.nodes.get(&id).ok()?.name,
        };
        Some(Last { id, name })
    }

    fn look_at_login(&self) {
        match platform::starts_at_login(&self.paths.config_home) {
            Ok(starts) => *lock(&self.start_at_login) = Some(starts),
            Err(e) => lock(&self.notices).push(format!("Whether the app starts at login is not known: {e}")),
        }
        (self.changed)();
    }

    /// Ask an engine how it is, and keep the answer for the launcher.
    fn check(&self, node: &Node) -> Check {
        let check = match self.nodes.token(node) {
            Ok(token) => self.checker.check(&node.base_url, token.as_deref()),
            Err(why) => {
                let check = self.checker.check(&node.base_url, None);
                Check { text: format!("{} · {why}", check.text), ..check }
            }
        };
        // the words of a stranger, possibly
        let check = Check { text: check.text.chars().take(500).collect(), ..check };
        // it may have been changed or deleted meanwhile
        if self.nodes.get(&node.id).is_ok_and(|now| now == *node) {
            lock(&self.checks).insert(node.id.clone(), check.clone());
            (self.changed)();
        }
        check
    }
}
