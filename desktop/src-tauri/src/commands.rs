//! What the launcher can ask for. The capability in `capabilities/` gives these to the launcher alone. They are all async, so
//! that none of them runs on the main thread.

use opentag_desktop_core::Action;
use tauri::async_runtime::spawn_blocking;
use tauri::AppHandle;

use crate::shell::Drawn;
use crate::HasShell;

/// Everything there is to draw. The launcher asks once; after that each change comes as the event `state`.
#[tauri::command]
pub async fn state(app: AppHandle) -> Drawn {
    app.shell().drawn()
}

/// Do something. The answer is what the person should know about it.
#[tauri::command]
pub async fn act(app: AppHandle, action: Action) -> Result<Option<String>, String> {
    spawn_blocking(move || app.shell().act(action)).await.map_err(|e| e.to_string())?
}

/// Show the web UI of an engine.
#[tauri::command]
pub async fn open(app: AppHandle, id: String) -> Result<(), String> {
    spawn_blocking(move || app.shell().open(&id)).await.map_err(|e| e.to_string())?
}
