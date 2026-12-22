//! The windows: the launcher, and those with the web UI of an engine. A window is made when it is shown and gone when it is
//! closed.
//!
//! The web UI finds in its window what a browser would give it, and `window.opentagDesktop`, which says so:
//! - `window.open` and `target="_blank"` with an address of the engine make another window of the app, all others go to the
//!   browser of the person.
//! - A file is put into the folder for downloads. The page gets the event `opentag-saved` with its path, or none if it failed.

use std::path::{Component, Path};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;

use opentag_desktop_core::Page;
use serde_json::Value;
use tauri::webview::{DownloadEvent, NewWindowResponse};
use tauri::{AppHandle, Emitter, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::shell::Drawn;
use crate::HasShell;

/// The label of the launcher, which is the only one in the capability.
const LAUNCHER: &str = "launcher";
/// As many windows can be opened by the pages of all engines together.
const MORE_AT_MOST: usize = 10;

pub struct Windows {
    handle: AppHandle,
    engines: Mutex<Vec<EngineWindow>>,
    made: AtomicUsize,
}

struct EngineWindow {
    label: String,
    /// What it was made for.
    page: Page,
    /// The page of the engine asked for it.
    more: bool,
}

impl Windows {
    pub fn new(handle: AppHandle) -> Self {
        Self { handle, engines: Mutex::default(), made: AtomicUsize::new(0) }
    }

    fn engines(&self) -> MutexGuard<'_, Vec<EngineWindow>> {
        self.engines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn launcher(&self) -> Option<WebviewWindow> {
        self.handle.get_webview_window(LAUNCHER)
    }

    /// The window with the web UI of an engine, and the page it was made for.
    pub fn engine(&self, id: &str) -> Option<(WebviewWindow, Page)> {
        let engines = self.engines();
        let open = engines.iter().find(|open| open.page.id == id && !open.more)?;
        Some((self.handle.get_webview_window(&open.label)?, open.page.clone()))
    }

    /// Bring the launcher to the front. It returns at once.
    pub fn show_launcher(&self) {
        let handle = self.handle.clone();
        thread::spawn(move || {
            if let Some(window) = handle.get_webview_window(LAUNCHER) {
                return to_front(&window);
            }
            let page = WebviewUrl::App("index.html".into());
            let window = WebviewWindowBuilder::new(&handle, LAUNCHER, page).title("opentag");
            // it fails when somebody else has just made it, which is as good
            let _ = window.inner_size(960.0, 680.0).min_inner_size(360.0, 480.0).build();
        });
    }

    pub fn draw_launcher(&self, drawn: &Drawn) {
        let _ = self.handle.emit_to(LAUNCHER, "state", drawn); // nobody hears it when there is no launcher
    }

    /// Show the web UI of an engine: the window there is, or a new one when the address or the token is not the same any more.
    pub fn show_engine(&self, page: Page) -> Result<(), String> {
        match self.engine(&page.id) {
            Some((window, open)) if open == page => {
                to_front(&window);
                Ok(())
            }
            _ => {
                self.close_engine(&page.id);
                let url = page.url();
                self.make(page, &url, false)
            }
        }
    }

    /// The page of an engine wants to show an address in another window.
    fn show_more(&self, page: Page, url: Url) {
        let handle = self.handle.clone();
        // not here: this is the main thread, and the page waits
        thread::spawn(move || {
            let shell = handle.shell();
            let done = if url.origin().ascii_serialization() != page.origin {
                shell.app.browse(url.as_str())
            } else if shell.windows.engines().iter().filter(|open| open.more).count() >= MORE_AT_MOST {
                Err("too many windows".into())
            } else {
                shell.windows.make(page, url.as_str(), true)
            };
            if let Err(why) = done {
                eprintln!("opentag: {url}: {why}");
            }
        });
    }

    fn make(&self, page: Page, url: &str, more: bool) -> Result<(), String> {
        let url: Url = url.parse().map_err(|e| format!("{url}: {e}"))?;
        // a label can be used again only when its window is gone, so each window has one of its own
        let label = format!("engine-{}", self.made.fetch_add(1, Ordering::Relaxed));
        self.engines().push(EngineWindow { label: label.clone(), page: page.clone(), more });
        let (width, height) = if more { (1000.0, 640.0) } else { (1280.0, 860.0) };
        let (origin, opens, handle) = (page.origin.clone(), page.clone(), self.handle.clone());
        let made = WebviewWindowBuilder::new(&self.handle, &label, WebviewUrl::External(url))
            .title(format!("{} · opentag", page.title))
            .inner_size(width, height)
            .min_inner_size(360.0, 480.0)
            .initialization_script(sign_in(&page))
            .on_navigation(move |url| url.origin().ascii_serialization() == origin)
            .on_new_window(move |url, _| {
                handle.shell().windows.show_more(opens.clone(), url);
                NewWindowResponse::Deny
            })
            .on_download(|webview, event| match event {
                DownloadEvent::Requested { destination, .. } => is_plain(destination),
                DownloadEvent::Finished { path, success, .. } => {
                    let _ = webview.eval(saved(path.as_deref().filter(|_| success)));
                    true
                }
                _ => true,
            })
            .build();
        made.map(|_| ()).map_err(|e| {
            self.closed(&label);
            format!("The window cannot be made: {e}")
        })
    }

    /// Close all windows with pages of this engine.
    pub fn close_engine(&self, id: &str) {
        let labels: Vec<_> =
            self.engines().iter().filter(|open| open.page.id == id).map(|open| open.label.clone()).collect();
        for label in labels {
            if let Some(window) = self.handle.get_webview_window(&label) {
                let _ = window.destroy();
            }
            self.closed(&label);
        }
    }

    pub fn close_all(&self) {
        for window in self.handle.webview_windows().values() {
            let _ = window.destroy();
        }
    }

    pub fn closed(&self, label: &str) {
        self.engines().retain(|open| open.label != label);
    }
}

fn to_front(window: &WebviewWindow) {
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
}

/// Runs before the scripts of the web UI and puts the token where they look for it. The window cannot leave the address of the
/// engine; the script looks once more where it is.
fn sign_in(page: &Page) -> String {
    let origin = Value::from(page.origin.as_str());
    let token = page.token.as_deref().map(Value::from);
    let token = token.map(|token| format!("window.sessionStorage.setItem(\"opentag.token\", {token});"));
    format!(
        "try {{ if (window.location.origin === {origin}) {{ window.opentagDesktop = true; {} }} }} catch (e) {{}}",
        token.unwrap_or_default()
    )
}

/// The page of an engine names the file. The name may not lead out of the folder that it is put into.
fn is_plain(destination: &Path) -> bool {
    destination.is_absolute() && !destination.components().any(|part| part == Component::ParentDir)
}

fn saved(path: Option<&Path>) -> String {
    let path = Value::from(path.map(|path| path.display().to_string()));
    format!("document.dispatchEvent(new CustomEvent(\"opentag-saved\", {{ detail: {path} }}))")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_is_for_the_address_of_the_engine() {
        let origin = "http://192.0.2.10:8080".to_owned();
        let page = Page { id: "a".into(), title: "A".into(), origin, token: Some("tok\"en</script>".into()) };
        let script = sign_in(&page);
        assert!(script.contains("if (window.location.origin === \"http://192.0.2.10:8080\") {"), "{script}");
        assert!(script.contains(r#""opentag.token", "tok\"en</script>")"#), "{script}");
        let without = sign_in(&Page { token: None, ..page });
        assert!(without.contains("opentagDesktop") && !without.contains("sessionStorage"), "{without}");
    }

    #[test]
    fn a_file_stays_in_the_folder_for_downloads_and_the_page_is_told() {
        let folder = std::env::temp_dir();
        assert!(is_plain(&folder.join("opentag-config-1.json")));
        assert!(!is_plain(&folder.join("../.profile")) && !is_plain(Path::new("x.json")));
        assert!(saved(Some(Path::new("/a \"b\".json"))).ends_with(r#"{ detail: "/a \"b\".json" }))"#));
        assert!(saved(None).ends_with("{ detail: null }))"));
    }
}
