//! The windows: the launcher, and one for each engine whose web UI is open. A window is made when it is shown and gone when it
//! is closed.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;

use opentag_desktop_core::Page;
use tauri::{AppHandle, Emitter, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::shell::Drawn;

/// The label of the launcher, which is the only one in the capability.
const LAUNCHER: &str = "launcher";

pub struct Windows {
    handle: AppHandle,
    /// The windows of engines: their label, and the page they were made for.
    engines: Mutex<Vec<(String, Page)>>,
    made: AtomicUsize,
}

impl Windows {
    pub fn new(handle: AppHandle) -> Self {
        Self { handle, engines: Mutex::default(), made: AtomicUsize::new(0) }
    }

    fn engines(&self) -> MutexGuard<'_, Vec<(String, Page)>> {
        self.engines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn launcher(&self) -> Option<WebviewWindow> {
        self.handle.get_webview_window(LAUNCHER)
    }

    /// The window with the web UI of an engine.
    pub fn engine(&self, id: &str) -> Option<WebviewWindow> {
        let label = self.engines().iter().find(|(_, page)| page.id == id).map(|(label, _)| label.clone());
        self.handle.get_webview_window(&label?)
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
        let mut engines = self.engines();
        if let Some(at) = engines.iter().position(|(_, open)| open.id == page.id) {
            let window = self.handle.get_webview_window(&engines[at].0);
            match window {
                Some(window) if engines[at].1 == page => {
                    to_front(&window);
                    return Ok(());
                }
                Some(window) => drop(window.destroy()),
                None => {}
            }
            engines.remove(at);
        }
        // a label can be used again only when its window is gone, so each window has one of its own
        let label = format!("engine-{}", self.made.fetch_add(1, Ordering::Relaxed));
        engines.push((label.clone(), page.clone()));
        drop(engines); // the window tells of its end on the main thread, which must not wait for this one
        let made = self.make(&label, &page);
        if made.is_err() {
            self.closed(&label);
        }
        made
    }

    fn make(&self, label: &str, page: &Page) -> Result<(), String> {
        let url: Url = page.url().parse().map_err(|e| format!("{}: {e}", page.origin))?;
        let origin = page.origin.clone();
        WebviewWindowBuilder::new(&self.handle, label, WebviewUrl::External(url))
            .title(format!("{} · opentag", page.title))
            .inner_size(1280.0, 860.0)
            .min_inner_size(360.0, 480.0)
            .initialization_script(sign_in(page))
            .on_navigation(move |url| url.origin().ascii_serialization() == origin)
            .build()
            .map(|_| ())
            .map_err(|e| format!("The window cannot be made: {e}"))
    }

    pub fn close_engine(&self, id: &str) {
        if let Some(window) = self.engine(id) {
            let _ = window.destroy();
        }
    }

    pub fn close_all(&self) {
        for window in self.handle.webview_windows().values() {
            let _ = window.destroy();
        }
    }

    pub fn closed(&self, label: &str) {
        self.engines().retain(|(open, _)| open != label);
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
    let Some(token) = &page.token else { return String::new() };
    let [origin, token] = [&page.origin, token].map(|text| serde_json::Value::from(text.as_str()).to_string());
    format!(
        "try {{ if (window.location.origin === {origin}) window.sessionStorage.setItem(\"opentag.token\", {token}); }} \
         catch (e) {{}}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_is_for_the_address_of_the_engine() {
        let origin = "http://192.0.2.10:8080".to_owned();
        let page = Page { id: "a".into(), title: "A".into(), origin, token: Some("tok\"en</script>".into()) };
        let script = sign_in(&page);
        assert!(script.contains("window.location.origin === \"http://192.0.2.10:8080\""), "{script}");
        assert!(script.contains(r#""tok\"en</script>""#), "{script}");
        assert_eq!(sign_in(&Page { token: None, ..page }), "");
    }
}
