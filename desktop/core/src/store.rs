//! A small JSON file that only this app writes: read once, kept in memory, written as a whole after a change.

use std::fs;
use std::io::ErrorKind;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use opentag_shared::files;
use opentag_shared::sync::lock;
use serde::de::DeserializeOwned;
use serde::Serialize;

pub struct Store<T> {
    path: PathBuf,
    /// Locked for a moment at a time, so that reading never waits for the disk.
    value: Mutex<T>,
    /// Held for as long as somebody edits.
    editing: Mutex<()>,
    /// Why the file could not be read at the start. It may be good, so it is not written over.
    unread: Option<String>,
}

impl<T: Clone + PartialEq + Serialize + DeserializeOwned> Store<T> {
    /// What the file holds, or `first` when there is none. A damaged file is set aside and the app goes on without it: the
    /// second value tells the person so.
    pub fn open(path: PathBuf, first: T, fallback: T) -> (Self, Option<String>) {
        let (value, unread, notice) = match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(value) => (value, None, None),
                Err(damage) => match set_aside(&path) {
                    Ok(aside) => {
                        let notice = format!(
                            "{} was damaged ({damage}). It is kept as {} and a new one is begun.",
                            path.display(),
                            aside.display()
                        );
                        (fallback, None, Some(notice))
                    }
                    Err(e) => unusable(&path, fallback, &format!("{damage}, and it cannot be renamed: {e}")),
                },
            },
            Err(e) if e.kind() == ErrorKind::NotFound => (first, None, None),
            Err(e) => unusable(&path, fallback, &e.to_string()),
        };
        (Self { path, value: Mutex::new(value), editing: Mutex::new(()), unread }, notice)
    }

    pub fn get(&self) -> T {
        lock(&self.value).clone()
    }

    /// A copy to change and [`save`](Edit::save). There is one at a time.
    pub fn edit(&self) -> Edit<'_, T> {
        let alone = lock(&self.editing);
        Edit { store: self, value: self.get(), _alone: alone }
    }
}

fn unusable<T>(path: &Path, fallback: T, why: &str) -> (T, Option<String>, Option<String>) {
    let why = format!("{} cannot be read ({why}). Nothing is saved until the app is started again.", path.display());
    (fallback, Some(why.clone()), Some(why))
}

fn set_aside(path: &Path) -> std::io::Result<PathBuf> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".damaged-{now}"));
    fs::rename(path, &name)?;
    Ok(name.into())
}

pub struct Edit<'a, T> {
    store: &'a Store<T>,
    value: T,
    _alone: MutexGuard<'a, ()>,
}

impl<T: Clone + PartialEq + Serialize> Edit<'_, T> {
    /// Write the file, if there is a change; then everybody sees the new value. After an error the old one holds.
    pub fn save(&self) -> Result<(), String> {
        if *lock(&self.store.value) == self.value {
            return Ok(());
        }
        if let Some(why) = &self.store.unread {
            return Err(why.clone());
        }
        let mut text = serde_json::to_vec_pretty(&self.value).map_err(|e| e.to_string())?;
        text.push(b'\n');
        let path = &self.store.path;
        files::replace_private(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        *lock(&self.store.value) = self.value.clone();
        Ok(())
    }
}

impl<T> Deref for Edit<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> DerefMut for Edit<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type List = Vec<String>;

    fn open(path: &Path) -> (Store<List>, Option<String>) {
        Store::open(path.to_owned(), vec!["first".into()], Vec::new())
    }

    #[test]
    fn a_change_is_seen_after_it_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/list.json");
        let (store, notice) = open(&path);
        assert_eq!((store.get(), notice), (vec!["first".to_owned()], None));
        assert!(store.edit().save().is_ok() && !path.exists(), "nothing changed, nothing is written");
        let mut edit = store.edit();
        edit.push("second".into());
        assert_eq!(store.get().len(), 1, "not yet, and nobody waits for it");
        edit.save().unwrap();
        assert_eq!(store.get().len(), 2);
        drop(edit);
        assert_eq!(open(&path).0.get(), store.get());
    }

    #[test]
    fn a_change_that_cannot_be_written_is_no_change() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("file"), "").unwrap();
        let (store, _) = open(&dir.path().join("list.json"));
        let store = Store { path: dir.path().join("file/list.json"), ..store };
        let mut edit = store.edit();
        edit.clear();
        assert!(edit.save().unwrap_err().contains("list.json"));
        assert_eq!(store.get(), ["first"]);
    }

    #[test]
    fn a_damaged_file_is_kept_and_named() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("list.json");
        fs::write(&path, "[\"a\", ").unwrap();
        let (store, notice) = open(&path);
        assert_eq!(store.get(), List::new(), "not what a new installation begins with");
        let aside = fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap().path();
        assert!(notice.unwrap().contains(&aside.display().to_string()));
        assert_eq!(fs::read_to_string(aside).unwrap(), "[\"a\", ");
        let mut edit = store.edit();
        edit.push("b".into());
        edit.save().unwrap();
        assert_eq!(open(&path).0.get(), ["b"]);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_written_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("list.json");
        fs::create_dir(&path).unwrap(); // stands for a file that another program holds
        let (store, notice) = open(&path);
        assert!(notice.unwrap().contains("cannot be read"));
        let mut edit = store.edit();
        edit.push("b".into());
        assert!(edit.save().is_err());
        assert!(path.is_dir() && store.get().is_empty());
    }
}
