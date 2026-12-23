//! The script files of a project: `scripts/<name>.js` next to `project.json`, never anything outside it.

use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};

/// A relative path inside the project: no `..`, no root, no drive, no backslash, `.js` for scripts.
pub(super) fn check_script_file(path: &str, file: &str) -> Result<(), String> {
    let bad = file.is_empty()
        || file.starts_with('/')
        || file.contains('\\')
        || file.contains('\0')
        || file.contains(':')
        || file.split('/').any(|l| l.is_empty() || l == "." || l == "..");
    if bad {
        return Err(format!("{path}: must be a relative path inside the project, without '..' (got {file:?})"));
    }
    if !file.starts_with("scripts/") || !file.ends_with(".js") {
        return Err(format!("{path}: must be a file scripts/<name>.js (got {file:?})"));
    }
    Ok(())
}

/// The biggest script file (a source in the project file itself has a lower limit).
pub const MAX_SCRIPT_FILE_BYTES: u64 = 256 * 1024;

/// The path of the script `file` (`scripts/<name>.js`) of the project in `project_dir`, and the reason it cannot be used: the
/// name leaves the project (`..`, a root, a drive, a backslash), the file is not there, is not a regular file, or is a link
/// that leads out of the project directory. The check follows links, so a link inside the project to a file inside it is fine.
pub fn resolve_script_file(project_dir: &Path, file: &str) -> Result<PathBuf, String> {
    check_script_file("script file", file)?;
    let root = std::fs::canonicalize(project_dir)
        .map_err(|e| format!("the project directory {} cannot be read: {e}", project_dir.display()))?;
    let joined = root.join(file);
    let real = match std::fs::canonicalize(&joined) {
        Ok(r) => r,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(format!("the script file {file} does not exist in the project directory"))
        }
        Err(e) => return Err(format!("the script file {file} cannot be read: {e}")),
    };
    if !real.starts_with(&root) {
        return Err(format!("the script file {file} is a link that leads outside the project directory; refused"));
    }
    if !real.is_file() {
        return Err(format!("the script file {file} is not a regular file"));
    }
    Ok(real)
}

/// The text of the script `file` of the project in `project_dir` (see [`resolve_script_file`]): UTF-8, at most
/// [`MAX_SCRIPT_FILE_BYTES`], not empty.
pub fn read_script_file(project_dir: &Path, file: &str) -> Result<String, String> {
    let real = resolve_script_file(project_dir, file)?;
    let f = std::fs::File::open(&real).map_err(|e| format!("the script file {file} cannot be read: {e}"))?;
    let mut bytes = Vec::new();
    f.take(MAX_SCRIPT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("the script file {file} cannot be read: {e}"))?;
    if bytes.len() as u64 > MAX_SCRIPT_FILE_BYTES {
        return Err(format!("the script file {file} is larger than {} KiB", MAX_SCRIPT_FILE_BYTES / 1024));
    }
    let text = String::from_utf8(bytes).map_err(|_| format!("the script file {file} is not UTF-8 text"))?;
    let text = text.strip_prefix('\u{feff}').map(str::to_string).unwrap_or(text);
    if text.trim().is_empty() {
        return Err(format!("the script file {file} is empty"));
    }
    Ok(text)
}
