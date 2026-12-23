//! Where a `file` connection that is made over the API may write: below the folders of `streams.file_dirs`. Both paths are
//! compared as the operating system will find them, so a `..` or a symbolic link leads nowhere else.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Refuses a `directory` that is not one of the folders `allowed` or below one, with a text that names them.
pub(super) fn check(directory: &str, allowed: &[String]) -> Result<(), String> {
    let place = found(Path::new(directory)).map_err(|e| format!("{directory} cannot be looked at: {e}"))?;
    if allowed.iter().filter_map(|dir| found(Path::new(dir)).ok()).any(|dir| place.starts_with(dir)) {
        return Ok(());
    }
    let allowed = if allowed.is_empty() { "there are none".into() } else { allowed.join(", ") };
    Err(format!(
        "{directory} is not below a folder that this node allows for file connections: {allowed} (streams.file_dirs in node.yaml)"
    ))
}

/// The folder that `path` leads to, relative to the working directory of the engine. What is not there yet is taken as it is
/// written.
fn found(path: &Path) -> io::Result<PathBuf> {
    let mut place = PathBuf::new();
    for part in std::path::absolute(path)?.components() {
        match part {
            Component::CurDir => {}
            // the links up to here are followed, so this is the folder above
            Component::ParentDir => {
                place.pop();
            }
            part => {
                place.push(part);
                if fs::symlink_metadata(&place).is_ok() {
                    // an error: the link leads nowhere, and somebody could still put something there
                    place = fs::canonicalize(&place)?;
                }
            }
        }
    }
    Ok(place)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("opentag-file-dirs-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("exports/old")).unwrap();
        fs::create_dir_all(d.join("exports-of-others")).unwrap();
        d
    }

    #[test]
    fn a_folder_below_an_allowed_one_is_taken_and_every_way_out_is_refused() {
        let d = dir("below");
        let at = |name: &str| d.join(name).display().to_string();
        let allowed = [at("exports"), at("not-there-yet")];
        for inside in
            ["exports", "exports/", "exports/old", "exports/new/deeper", "exports/old/../new", "not-there-yet/a"]
        {
            assert_eq!(check(&at(inside), &allowed), Ok(()), "{inside}");
        }
        for outside in [
            "exports/..",
            "exports/../exports-of-others",
            "exports/new/../../exports-of-others",
            "exports-of-others",
            "not-there-yet/../../x",
            "",
        ] {
            let refused = check(&at(outside), &allowed).unwrap_err();
            assert!(refused.contains(&allowed.join(", ")), "it names the folders: {refused}");
        }
        assert!(check(&at("exports"), &[]).unwrap_err().contains("there are none"));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_relative_folder_is_one_of_the_working_directory() {
        let allowed = ["data/exports".to_string()];
        let here = std::env::current_dir().unwrap();
        assert_eq!(check("data/exports/a", &allowed), Ok(()));
        assert_eq!(check("./data/x/../exports", &allowed), Ok(()));
        assert_eq!(check(&here.join("data/exports/a").display().to_string(), &allowed), Ok(()));
        assert!(check("data", &allowed).is_err() && check("data/exports/../../src", &allowed).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_counts_as_where_it_leads() {
        use std::os::unix::fs::symlink;
        let d = dir("links");
        let at = |name: &str| d.join(name).display().to_string();
        symlink(d.join("exports-of-others"), d.join("exports/out")).unwrap();
        symlink(d.join("exports/old"), d.join("way-in")).unwrap();
        symlink(d.join("nowhere"), d.join("exports/dangling")).unwrap();
        let allowed = [at("exports")];
        assert!(check(&at("exports/out"), &allowed).is_err() && check(&at("exports/out/new"), &allowed).is_err());
        assert!(
            check(&at("exports/out/../old"), &allowed).is_err(),
            "above the target of the link, not above the link"
        );
        assert_eq!(check(&at("way-in/new"), &allowed), Ok(()));
        assert!(check(&at("exports/dangling"), &allowed).unwrap_err().contains("cannot be looked at"));
        // the allowed folder may be a link itself
        assert_eq!(check(&at("exports/old/a"), &[at("way-in")]), Ok(()));
        fs::remove_dir_all(&d).unwrap();
    }
}
