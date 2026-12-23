//! `opentag.ui.env`: the secrets that were typed into the web UI, `KEY=VALUE` lines next to `node.yaml` (mode 0600).
//!
//! `node.yaml` keeps only the names of variables. The first login ([`setup`](super::setup)) puts the password of the broker here,
//! and the connections of the streams their secrets. The engine reads the file at its start and at every
//! reload ([`load_ui_env`]) and answers for it in [`secrets`]: a variable that the environment sets wins over it, so a
//! deployment that keeps its secrets in `/etc/opentag/opentag.env` or the service environment is not changed by it. The
//! admin's own `opentag.env` is never rewritten (the service account cannot replace it, RT-05).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use opentag_shared::files::{prepare_private, replace_private, Prepared};
use opentag_shared::owner::Owner;

use crate::secrets;
use crate::sync::lock;

/// The file, in the config directory.
pub const UI_ENV_FILE: &str = "opentag.ui.env";

/// The `KEY=VALUE` lines of an environment file, this one and the one the Windows service reads: `#` comments, blank lines,
/// an optional `export `, and one pair of single or double quotes. Malformed lines are skipped.
pub fn parse_env(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let mut value = value.trim();
        for q in ['"', '\''] {
            if value.len() >= 2 && value.starts_with(q) && value.ends_with(q) {
                value = &value[1..value.len() - 1];
                break;
            }
        }
        out.push((key.to_string(), value.to_string()));
    }
    out
}

/// Have the engine use what `<dir>/opentag.ui.env` holds now. A file that is not there or cannot be read changes nothing.
pub fn load_ui_env(dir: &Path) {
    if let Some(values) = stored(dir) {
        secrets::keep(values);
    }
}

/// The variables in the file; `None` when it cannot be read.
pub fn stored(dir: &Path) -> Option<BTreeMap<String, String>> {
    let text = fs::read_to_string(dir.join(UI_ENV_FILE)).ok()?;
    Some(parse_env(&text).into_iter().collect())
}

/// Take `variable` out of the file, if it is there and holds what `is_it` knows. Returns whether it was.
pub fn forget_env(dir: &Path, variable: &str, is_it: &dyn Fn(&str) -> bool) -> io::Result<bool> {
    let failed = |what: &str, e: io::Error| {
        io::Error::new(e.kind(), format!("cannot {what} {}: {e}", dir.join(UI_ENV_FILE).display()))
    };
    let mut env = UiEnv::read(dir).map_err(|e| failed("read", e))?;
    if !env.all().get(variable).is_some_and(|value| is_it(value)) {
        return Ok(false);
    }
    env.remove(variable);
    env.write().map_err(|e| failed("write", e))?;
    Ok(true)
}

/// Can the file hold `value`? The error names the variable and not the value.
pub(super) fn check(name: &str, value: &str) -> Result<(), String> {
    env_line(name, value).map(drop)
}

/// The file as an edit of the configuration changes it: read, changed, written as a whole, and put back when a later step of
/// the edit fails. There is one such edit at a time, whoever makes it.
pub(super) struct UiEnv<'a> {
    _one: MutexGuard<'static, ()>,
    dir: &'a Path,
    /// `None`: there is no file.
    old: Option<String>,
    new: String,
}

impl<'a> UiEnv<'a> {
    pub fn read(dir: &'a Path) -> io::Result<Self> {
        static ONE: Mutex<()> = Mutex::new(());
        let one = lock(&ONE);
        let old = match fs::read_to_string(dir.join(UI_ENV_FILE)) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        Ok(Self { _one: one, dir, new: old.clone().unwrap_or_default(), old })
    }

    /// The variables after the edit.
    pub fn all(&self) -> BTreeMap<String, String> {
        parse_env(&self.new).into_iter().collect()
    }

    /// Set a variable: in the place of its line, or at the end.
    pub fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        let new = env_line(name, value)?;
        let mut lines: Vec<&str> = self.new.lines().collect();
        if lines.is_empty() {
            lines.push("# Written by the opentag web UI. Secrets: keep this file readable by the engine only.");
        }
        match lines.iter().position(|line| key_of(line) == Some(name)) {
            Some(at) => lines[at] = &new,
            None => lines.push(&new),
        }
        self.new = lines.join("\n") + "\n";
        Ok(())
    }

    pub fn remove(&mut self, name: &str) {
        if self.new.lines().any(|line| key_of(line) == Some(name)) {
            let lines: Vec<&str> = self.new.lines().filter(|line| key_of(line) != Some(name)).collect();
            self.new = lines.join("\n") + "\n";
        }
    }

    /// The owner of the file keeps it, also when root does this.
    pub fn write(&self) -> io::Result<()> {
        let path = self.dir.join(UI_ENV_FILE);
        prepare_private(&path, &self.new, Owner::of(&path)).and_then(Prepared::put)
    }

    /// Put the file back as it was before [`write`](Self::write).
    pub fn undo(&self) {
        let path = self.dir.join(UI_ENV_FILE);
        let _ = match &self.old {
            Some(old) => replace_private(&path, old),
            None => fs::remove_file(&path),
        };
    }
}

/// The variable a line sets.
fn key_of(line: &str) -> Option<&str> {
    let line = line.trim_start();
    line.strip_prefix("export ").unwrap_or(line).split_once('=').map(|(key, _)| key.trim())
}

/// `KEY=VALUE` for the file, quoted when the value would not read back as written. An error names the variable, not the value.
fn env_line(key: &str, value: &str) -> Result<String, String> {
    if value.chars().any(|c| c.is_control()) {
        return Err(format!("{key}: control characters are not allowed"));
    }
    let plain = value == value.trim()
        && !(value.len() >= 2 && (value.starts_with(['"', '\'']) && value.ends_with(['"', '\''])));
    if plain {
        Ok(format!("{key}={value}"))
    } else if !value.contains('"') {
        Ok(format!("{key}=\"{value}\""))
    } else if !value.contains('\'') {
        Ok(format!("{key}='{value}'"))
    } else {
        Err(format!("{key}: a value with leading or trailing spaces cannot hold both quote kinds"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("opentag-ui-env-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// The one test of this crate that loads a file: what is kept of it is one for the process.
    #[test]
    fn the_file_is_read_where_the_environment_has_nothing_and_never_put_into_it() {
        let d = dir("load");
        load_ui_env(&d);
        assert_eq!(secrets::value("OPENTAG_LOAD_A"), None, "no login yet");
        fs::write(d.join(UI_ENV_FILE), "OPENTAG_LOAD_A=new\nOPENTAG_LOAD_B=new\nOPENTAG_LOAD_C=new\n").unwrap();
        std::env::set_var("OPENTAG_LOAD_B", "the admin's own");
        std::env::set_var("OPENTAG_LOAD_C", "");
        load_ui_env(&d);
        let now = ["A", "B", "C"].map(|name| secrets::value(&format!("OPENTAG_LOAD_{name}")).unwrap());
        assert_eq!(now, ["new", "the admin's own", "new"]);
        assert!(std::env::var_os("OPENTAG_LOAD_A").is_none());
        let before = secrets::changes("OPENTAG_LOAD_A");
        fs::write(d.join(UI_ENV_FILE), "OPENTAG_LOAD_A=newer\n").unwrap();
        assert_eq!(secrets::value("OPENTAG_LOAD_A").as_deref(), Some("new"), "until it is loaded again");
        load_ui_env(&d);
        assert_eq!(secrets::value("OPENTAG_LOAD_A").as_deref(), Some("newer"));
        assert_eq!(secrets::changes("OPENTAG_LOAD_A"), before + 1);
        fs::remove_dir_all(&d).unwrap();
        load_ui_env(&d);
        assert_eq!(secrets::value("OPENTAG_LOAD_A").as_deref(), Some("newer"), "a file that is gone changes nothing");
    }

    #[test]
    fn an_edit_changes_its_own_lines_and_can_be_undone() {
        let d = dir("edit");
        let text = || fs::read_to_string(d.join(UI_ENV_FILE)).unwrap();
        let mut env = UiEnv::read(&d).unwrap();
        env.remove("A");
        assert_eq!(env.new, env.old.clone().unwrap_or_default());
        env.set("A", "p w#d").unwrap();
        env.set("B", " x ").unwrap();
        assert!(env.set("C", "two\nlines").is_err());
        env.write().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(d.join(UI_ENV_FILE)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(parse_env(&text()), [("A", "p w#d"), ("B", " x ")].map(|(k, v)| (k.to_string(), v.to_string())));
        env.undo();
        assert!(!d.join(UI_ENV_FILE).exists(), "there was none before");
        drop(env);

        fs::write(d.join(UI_ENV_FILE), "# mine\nexport A=1\nB=2\n").unwrap();
        let mut env = UiEnv::read(&d).unwrap();
        env.set("A", "3").unwrap();
        env.remove("B");
        assert_eq!(env.all(), BTreeMap::from([("A".to_string(), "3".to_string())]));
        env.write().unwrap();
        assert_eq!(text(), "# mine\nA=3\n");
        env.undo();
        assert_eq!(text(), "# mine\nexport A=1\nB=2\n");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn one_line_of_the_env_file_is_forgotten_when_it_holds_what_is_meant() {
        let d = dir("forget");
        assert!(!forget_env(&d, "A", &|_| true).unwrap(), "no file, nothing to forget");
        assert!(!d.join(UI_ENV_FILE).exists());
        let text = "# a comment\nexport A=\"1 \"\nB=2\n\nA_LONGER=1\n";
        fs::write(d.join(UI_ENV_FILE), text).unwrap();
        assert!(!forget_env(&d, "A", &|value| value == "1").unwrap());
        assert!(!forget_env(&d, "C", &|_| true).unwrap());
        assert_eq!(fs::read_to_string(d.join(UI_ENV_FILE)).unwrap(), text);
        assert!(forget_env(&d, "A", &|value| value == "1 ").unwrap());
        assert_eq!(fs::read_to_string(d.join(UI_ENV_FILE)).unwrap(), "# a comment\nB=2\n\nA_LONGER=1\n");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn an_environment_file_is_read_line_by_line() {
        let text = "\u{feff}# secrets\nOPENTAG_API_TOKEN=abc123\n\nexport OPENTAG_MQTT_PASSWORD=\"p w=d\"\nQ='x'\nbad line\n=novalue\nEMPTY=\n";
        let want = [("OPENTAG_API_TOKEN", "abc123"), ("OPENTAG_MQTT_PASSWORD", "p w=d"), ("Q", "x"), ("EMPTY", "")];
        assert_eq!(parse_env(text), want.map(|(key, value)| (key.to_string(), value.to_string())));
    }

    #[test]
    fn env_values_read_back_as_written() {
        for v in ["plain", " lead", "tr ail ", "\"q\"", "it's \"x\" ", "a#b=c"] {
            match env_line("K", v) {
                Ok(line) => assert_eq!(parse_env(&line), vec![("K".to_string(), v.to_string())], "{v:?}"),
                Err(_) => assert!(v.contains('"') && v.contains('\'')),
            }
        }
        assert!(env_line("K", "a\nb").is_err());
    }
}
