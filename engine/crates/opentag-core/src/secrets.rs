//! The secrets of this process by the name of their variable. The configuration holds only names (`password_env`), and
//! everything that needs the value asks [`value`]: the environment first, then what the web UI keeps in `opentag.ui.env`
//! ([`ui_env`](crate::config::ui_env)).
//!
//! What the file held when it was read last is kept here and not put into the environment: changing the environment of a
//! process while its threads read it is not safe. So a secret that is changed in the web UI counts from the next reload.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::RwLock;

use crate::sync::{rlock, wlock};

static KEPT: RwLock<Kept> = RwLock::new(Kept::new());

/// The value of the variable `name`: that of the environment, else that of the web UI's file. One that is set to nothing
/// is not set.
pub fn value(name: &str) -> Option<String> {
    of_environment(name).or_else(|| rlock(&KEPT).values.get(name).cloned())
}

/// The value that the environment of the engine itself gives `name`. It wins over the file.
pub fn of_environment(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// How often the value of `name` has changed since the engine started: what a part of the engine compares to know that
/// it has to log in again. It says nothing about the value.
pub fn changes(name: &str) -> u64 {
    match of_environment(name) {
        Some(_) => 0,
        None => rlock(&KEPT).changes.get(name).copied().unwrap_or(0),
    }
}

/// Keep `values`, all that the file holds now, in place of what it held before.
pub fn keep(values: BTreeMap<String, String>) {
    wlock(&KEPT).replace(values);
}

/// The variables that [`keep`] of `values` would give another value.
pub fn waiting(values: &BTreeMap<String, String>) -> BTreeSet<String> {
    let mut names = rlock(&KEPT).differing(values);
    names.retain(|name| of_environment(name).is_none());
    names
}

/// What the file held when it was read last.
struct Kept {
    values: BTreeMap<String, String>,
    /// How often the value of a variable has changed.
    changes: BTreeMap<String, u64>,
}

impl Kept {
    const fn new() -> Self {
        Self { values: BTreeMap::new(), changes: BTreeMap::new() }
    }

    fn replace(&mut self, mut values: BTreeMap<String, String>) {
        for name in self.differing(&values) {
            *self.changes.entry(name).or_default() += 1;
        }
        values.retain(|_, value| !value.is_empty());
        self.values = values;
    }

    fn differing(&self, new: &BTreeMap<String, String>) -> BTreeSet<String> {
        let set = |name: &str| new.get(name).filter(|value| !value.is_empty());
        self.values.keys().chain(new.keys()).filter(|name| self.values.get(*name) != set(name)).cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    #[test]
    fn a_change_of_a_value_is_counted_and_what_left_the_file_is_forgotten() {
        let mut kept = Kept::new();
        kept.replace(file(&[("A", "one"), ("B", "same"), ("EMPTY", "")]));
        assert_eq!(kept.values, file(&[("A", "one"), ("B", "same")]), "a variable set to nothing is not set");
        kept.replace(file(&[("A", "two"), ("B", "same")]));
        kept.replace(file(&[("A", "two")]));
        assert_eq!(kept.values, file(&[("A", "two")]));
        let count = |name: &str| kept.changes.get(name).copied();
        assert_eq!((count("A"), count("B"), count("EMPTY")), (Some(2), Some(2), None));
        assert!(kept.differing(&file(&[("A", "two"), ("EMPTY", "")])).is_empty());
        assert_eq!(kept.differing(&file(&[("B", "back")])), BTreeSet::from(["A".into(), "B".into()]));
    }

    #[test]
    fn the_environment_has_no_changes_to_wait_for() {
        std::env::set_var("OPENTAG_KEPT_OWN", "the admin's own");
        std::env::set_var("OPENTAG_KEPT_EMPTY", "");
        assert_eq!(of_environment("OPENTAG_KEPT_OWN").as_deref(), Some("the admin's own"));
        assert_eq!(of_environment("OPENTAG_KEPT_EMPTY"), None);
        let names = waiting(&file(&[("OPENTAG_KEPT_OWN", "ui"), ("OPENTAG_KEPT_EMPTY", "ui")]));
        assert!(names.contains("OPENTAG_KEPT_EMPTY") && !names.contains("OPENTAG_KEPT_OWN"), "{names:?}");
        assert_eq!(changes("OPENTAG_KEPT_OWN"), 0);
    }
}
