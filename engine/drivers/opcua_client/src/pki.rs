//! Where the client keeps its certificate store when the device sets no `pki_dir` (D-658).
//!
//! It used to be `<temp>/opencap-opcua-client-pki`: one folder for every user of the machine, in a directory anyone can write to,
//! so another local user could create it first and put a certificate in `trusted/` (the client would then trust a server it should
//! refuse), and a clean-up of the temporary directory lost the trust list. The default is now a folder of the user's own state
//! directory (`$XDG_STATE_HOME` or `~/.local/state` on Unix, `%LOCALAPPDATA%` on Windows), kept across restarts; only a process
//! with neither falls back to the temporary directory. On Unix the default folder must belong to the user running the engine and
//! not be writable by others: it is created `0700`, and one that fails the check is refused with a message that says so.

use std::path::{Path, PathBuf};

/// The default store's folder name under the state directory.
const NAME: &str = "opcua-client-pki";

/// The default certificate store of this process's user (see the module docs). Not created here.
pub fn default_dir() -> PathBuf {
    default_dir_from(|k| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from))
}

fn default_dir_from(env: impl Fn(&str) -> Option<PathBuf>) -> PathBuf {
    let base = if cfg!(windows) {
        env("LOCALAPPDATA")
    } else {
        env("XDG_STATE_HOME").or_else(|| env("HOME").map(|h| h.join(".local").join("state")))
    };
    match base {
        Some(b) => b.join("opencap").join(NAME),
        // no home: the temporary directory, one folder per user (the ownership check below still applies)
        None => std::env::temp_dir().join(format!("opencap-{NAME}-{}", user_tag())),
    }
}

#[cfg(unix)]
fn user_tag() -> String {
    // the owner of a file this process creates is its effective user
    let probe = std::env::temp_dir().join(format!(".opencap-uid-{}", std::process::id()));
    let uid = std::fs::write(&probe, b"").and_then(|()| std::fs::metadata(&probe)).map(|m| {
        use std::os::unix::fs::MetadataExt;
        m.uid()
    });
    let _ = std::fs::remove_file(&probe);
    uid.map_or_else(|_| "user".into(), |u| u.to_string())
}

#[cfg(not(unix))]
fn user_tag() -> String {
    std::env::var("USERNAME").unwrap_or_else(|_| "user".into())
}

/// Creates the default store `dir` if needed and checks that it is this user's own: on Unix owned by the effective user and not
/// writable by group or others (a new folder is made `0700`). The error says what is wrong and that `pki_dir` sets another folder.
pub fn ensure_private(dir: &Path) -> Result<(), String> {
    let fail = |why: String| {
        format!("the OPC UA client's certificate store {}: {why}; set pki_dir to a folder of your own", dir.display())
    };
    if !dir.exists() {
        std::fs::create_dir_all(dir).map_err(|e| fail(format!("cannot create it: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| fail(format!("cannot make it private: {e}")))?;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(dir).map_err(|e| fail(e.to_string()))?;
        if !meta.is_dir() {
            return Err(fail("it is not a folder (or is a link)".into()));
        }
        let probe = dir.join(format!(".owner-{}", std::process::id()));
        let me = std::fs::write(&probe, b"").and_then(|()| std::fs::metadata(&probe)).map(|m| m.uid());
        let _ = std::fs::remove_file(&probe);
        let me = me.map_err(|e| fail(format!("cannot write in it: {e}")))?;
        if meta.uid() != me {
            return Err(fail(format!("it belongs to user {}, not to the user running the engine ({me})", meta.uid())));
        }
        if meta.mode() & 0o022 != 0 {
            return Err(fail(format!("others can write to it (mode {:o})", meta.mode() & 0o777)));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_is_in_the_users_state_directory() {
        let env = |k: &str| match k {
            "HOME" => Some(PathBuf::from("/home/ada")),
            "LOCALAPPDATA" => Some(PathBuf::from(r"C:\Users\ada\AppData\Local")),
            _ => None,
        };
        let d = default_dir_from(env);
        if cfg!(windows) {
            assert_eq!(d, PathBuf::from(r"C:\Users\ada\AppData\Local").join("opencap").join(NAME));
        } else {
            assert_eq!(d, PathBuf::from("/home/ada/.local/state/opencap").join(NAME));
            let x = default_dir_from(|k| (k == "XDG_STATE_HOME").then(|| PathBuf::from("/var/lib/s")));
            assert_eq!(x, PathBuf::from("/var/lib/s/opencap").join(NAME));
        }
        let none = default_dir_from(|_| None);
        assert!(none.starts_with(std::env::temp_dir()) && none.to_string_lossy().contains("opencap-opcua-client-pki-"));
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_others_can_write_to_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("opencap-pki-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let d = root.join("store");
        ensure_private(&d).expect("a new folder is made private");
        assert_eq!(std::fs::metadata(&d).unwrap().permissions().mode() & 0o777, 0o700);
        ensure_private(&d).expect("and accepted again");
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o777)).unwrap();
        let e = ensure_private(&d).unwrap_err();
        assert!(e.contains("others can write") && e.contains("pki_dir"), "{e}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
