//! Windows: a value under the `Run` key of the person, set with `reg.exe`, which every Windows has.

use std::path::Path;
use std::{env, io};

use opentag_shared::child;

use super::{MINIMIZED, NAME};

const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

pub(super) fn computer_name() -> Option<String> {
    env::var("COMPUTERNAME").ok()
}

/// Show an address in the browser of the person.
pub(crate) fn browse(url: &str) -> io::Result<bool> {
    let mut open = child::command(Path::new("rundll32.exe"));
    Ok(open.args(["url.dll,FileProtocolHandler", url]).status()?.success())
}

pub(crate) fn starts_at_login(_: &Path) -> Result<bool, String> {
    Ok(reg(&["query", KEY, "/v", NAME])?.0)
}

pub(crate) fn set_start_at_login(config_home: &Path, wanted: bool) -> Result<(), String> {
    let (done, said) = if wanted {
        let app = env::current_exe().map_err(|e| e.to_string())?;
        reg(&["add", KEY, "/v", NAME, "/t", "REG_SZ", "/d", &command_line(&app), "/f"])?
    } else if starts_at_login(config_home)? {
        reg(&["delete", KEY, "/v", NAME, "/f"])?
    } else {
        return Ok(());
    };
    if !done {
        return Err(format!("cannot change what starts at login: {said}"));
    }
    Ok(())
}

/// The path may hold spaces.
fn command_line(app: &Path) -> String {
    format!("\"{}\" {MINIMIZED}", app.display())
}

/// Whether it worked, and what it said.
fn reg(args: &[&str]) -> Result<(bool, String), String> {
    let failed = |e: io::Error| format!("cannot run reg.exe: {e}");
    let done = child::command("reg").args(args).output().map_err(failed)?;
    let said = [done.stdout, done.stderr].concat();
    Ok((done.status.success(), String::from_utf8_lossy(&said).trim().to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_path_of_the_app_may_hold_spaces() {
        let app = Path::new(r"C:\Program Files\opentag-desktop\opentag-desktop.exe");
        assert_eq!(command_line(app), r#""C:\Program Files\opentag-desktop\opentag-desktop.exe" --minimized"#);
    }
}
