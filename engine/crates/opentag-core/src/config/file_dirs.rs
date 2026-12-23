//! Where a `file` connection that is made over the API may write: below the folders of `streams.file_dirs`. Both paths are
//! compared as the operating system will find them, so a `..` or a symbolic link leads nowhere else.
//!
//! A look at a share whose server is away can take minutes, and an edit holds up all others while it looks. So every folder
//! is looked at on a thread of its own, and one that does not answer in time is not allowed.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

/// How the folders are looked at.
struct Look {
    /// How long they may take to answer, all together.
    limit: Duration,
    find: fn(&Path) -> io::Result<PathBuf>,
    /// The looks that have not ended yet. Each has a thread for as long as the operating system waits.
    hanging: &'static AtomicUsize,
}

const MAX_HANGING: usize = 32;

/// Refuses a `directory` that is not one of the folders `allowed` or below one, with a text that names them.
pub(super) fn check(directory: &str, allowed: &[String]) -> Result<(), String> {
    if on_a_new_server(directory, allowed) {
        return Err(format!("{directory} is on another computer, where streams.file_dirs in node.yaml has no folder"));
    }
    static HANGING: AtomicUsize = AtomicUsize::new(0);
    Look { limit: Duration::from_secs(2), find: found, hanging: &HANGING }.check(directory, allowed)
}

/// Whether a look at `path` leads to another computer than the paths `known` do. Windows logs in there with the account of the
/// engine as soon as it looks at `\\server\share`, so somebody else must not choose the server.
pub(super) fn on_a_new_server(path: &str, known: &[String]) -> bool {
    cfg!(windows) && has_a_new_server(path, known)
}

fn has_a_new_server(path: &str, known: &[String]) -> bool {
    let Some(server) = server(path) else { return false };
    // `\\?\`, `\??\` and `\\.\` lead anywhere
    ["?", "??", "."].contains(&&*server) || known.iter().all(|known| self::server(known).as_ref() != Some(&server))
}

/// The `server` of `\\server\share`, with slashes of either kind.
fn server(path: &str) -> Option<String> {
    let slash = |c: char| c == '\\' || c == '/';
    let rest = path.strip_prefix(slash)?;
    if !rest.starts_with(|c| slash(c) || c == '?') {
        return None;
    }
    Some(rest.trim_start_matches(slash).split(slash).next().unwrap_or_default().to_lowercase())
}

impl Look {
    fn check(&self, directory: &str, allowed: &[String]) -> Result<(), String> {
        let until = Instant::now() + self.limit;
        let left = || until.saturating_duration_since(Instant::now());
        let place = self.at(&[directory.into()]).recv_timeout(left());
        let place = place.map_err(|_| format!("{directory} does not answer; is its server there?"))?;
        let place = place.map_err(|e| format!("{directory} cannot be looked at: {e}"))?;
        let answers = self.at(allowed);
        let mut answered = 0;
        while let Ok(dir) = answers.recv_timeout(left()) {
            if dir.is_ok_and(|dir| place.starts_with(dir)) {
                return Ok(());
            }
            answered += 1;
        }
        let silent = if answered < allowed.len() { "; not all of them answer" } else { "" };
        let allowed = if allowed.is_empty() { "there are none".into() } else { allowed.join(", ") };
        Err(format!(
            "{directory} is not below a folder that this node allows for file connections: {allowed} (streams.file_dirs in node.yaml){silent}"
        ))
    }

    /// Where each of the `folders` is, in the order in which they answer.
    fn at(&self, folders: &[String]) -> Receiver<io::Result<PathBuf>> {
        let (answer, answers) = mpsc::channel();
        for folder in folders {
            let (answer, folder, find, hanging) = (answer.clone(), folder.clone(), self.find, self.hanging);
            let work = move || {
                let place = find(Path::new(&folder));
                hanging.fetch_sub(1, Relaxed);
                let _ = answer.send(place); // nobody may be waiting any more
            };
            let free = hanging.fetch_add(1, Relaxed) < MAX_HANGING;
            if !free || thread::Builder::new().name("file-dirs".into()).spawn(work).is_err() {
                hanging.fetch_sub(1, Relaxed);
            }
        }
        answers
    }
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
    fn a_path_of_windows_that_names_another_server_is_known_before_anybody_looks_at_it() {
        let known = [r"D:\exports".to_string(), r"\\Files\exports".to_string()];
        for new in [
            r"\\192.0.2.9\x",
            r"//other/exports/a",
            r"\/other\exports",
            r"\\?\UNC\files\exports",
            r"\??\UNC\other\x",
            r"\\.\pipe\x",
        ] {
            assert!(has_a_new_server(new, &known), "{new}");
        }
        for not_new in
            [r"\\files\exports\erp", "//FILES/other", r"D:\exports\erp", r"\exports", "data/exports//erp", ""]
        {
            assert!(!has_a_new_server(not_new, &known), "{not_new}");
        }
        assert!(has_a_new_server(r"\\files\exports", &known[..1]));
        let refused = check(r"\\files.invalid\exports", &["data/exports".into()]).unwrap_err();
        assert_eq!(refused.contains("another computer"), cfg!(windows), "{refused}");
    }

    #[test]
    fn a_folder_that_does_not_answer_is_refused_in_time_and_holds_up_no_other() {
        fn find(path: &Path) -> io::Result<PathBuf> {
            if path.starts_with("/mnt/away") {
                thread::sleep(Duration::from_secs(20));
            }
            Ok(path.into())
        }
        static HANGING: AtomicUsize = AtomicUsize::new(0);
        let begun = Instant::now();
        let look = Look { limit: Duration::from_secs(1), find, hanging: &HANGING };
        let check = |dir: &str| look.check(dir, &["/mnt/away".into(), "/srv/exports".into()]);
        assert_eq!(check("/srv/exports/a"), Ok(()), "the other folder is not waited for");
        assert!(check("/mnt/away/a").unwrap_err().starts_with("/mnt/away/a does not answer"));
        let refused = check("/srv/a").unwrap_err();
        assert!(
            refused.contains("/mnt/away, /srv/exports") && refused.ends_with("not all of them answer"),
            "{refused}"
        );
        // each leaves a look that hangs, and there is an end to them
        while check("/srv/exports/a").is_ok() {
            assert!(HANGING.load(Relaxed) <= MAX_HANGING);
        }
        assert!(begun.elapsed() < Duration::from_secs(15), "it waited for a folder");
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
