//! Linux: a `.desktop` file in the autostart folder of the person (freedesktop.org).

use std::path::{Path, PathBuf};
use std::{env, fs, io};

use opentag_shared::{child, files};

use super::{MINIMIZED, NAME};

pub(super) fn computer_name() -> Option<String> {
    fs::read_to_string("/proc/sys/kernel/hostname").ok()
}

/// Show an address in the browser of the person. It may take as long as the browser runs.
pub(crate) fn browse(url: &str) -> io::Result<bool> {
    let mut open = child::command(Path::new("xdg-open"));
    // an AppImage has its own libraries, which another program does not start with
    open.env_remove("LD_LIBRARY_PATH").arg(url);
    Ok(open.status()?.success())
}

fn entry(config_home: &Path) -> PathBuf {
    config_home.join("autostart").join(format!("{NAME}.desktop"))
}

pub(crate) fn starts_at_login(config_home: &Path) -> Result<bool, String> {
    Ok(entry(config_home).is_file())
}

pub(crate) fn set_start_at_login(config_home: &Path, wanted: bool) -> Result<(), String> {
    let entry = entry(config_home);
    let done = if wanted {
        app().and_then(|app| files::replace(&entry, text(&app)))
    } else {
        fs::remove_file(&entry).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
    };
    done.map_err(|e| format!("cannot change {}: {e}", entry.display()))
}

/// The program to start: of an AppImage the file itself, because the program in it is somewhere else each time.
fn app() -> io::Result<PathBuf> {
    match env::var_os("APPIMAGE").filter(|path| !path.is_empty()) {
        Some(image) => Ok(image.into()),
        None => env::current_exe(),
    }
}

fn text(app: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=opentag\nComment=opentag engines and their web UI\n\
         Exec={} {MINIMIZED}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        quoted(&app.display().to_string())
    )
}

/// An argument of an `Exec` line, as the Desktop Entry Specification quotes it. `%` would begin a field code.
fn quoted(arg: &str) -> String {
    let mut out = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' | '\\' => out.extend(['\\', c]),
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out + "\""
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_path_of_the_app_may_hold_anything() {
        assert_eq!(quoted("/opt/open cap/app"), "\"/opt/open cap/app\"");
        assert_eq!(quoted("/a\"b$c`d\\e%f"), "\"/a\\\"b\\$c\\`d\\\\e%%f\"");
        let text = text(Path::new("/usr/bin/opentag-desktop"));
        assert!(text.starts_with("[Desktop Entry]\nType=Application\n"), "{text}");
        assert!(text.contains("\nExec=\"/usr/bin/opentag-desktop\" --minimized\n"), "{text}");
    }

    #[test]
    fn it_is_switched_on_and_off_again() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("autostart/opentag-desktop.desktop");
        assert_eq!(starts_at_login(home.path()), Ok(false));
        for _ in 0..2 {
            set_start_at_login(home.path(), true).unwrap();
            assert_eq!(starts_at_login(home.path()), Ok(true));
        }
        assert!(fs::read_to_string(&file).unwrap().contains(&env::current_exe().unwrap().display().to_string()));
        for _ in 0..2 {
            set_start_at_login(home.path(), false).unwrap();
            assert_eq!(starts_at_login(home.path()), Ok(false));
        }
        assert!(!file.exists());
    }
}
