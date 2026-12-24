//! What is true of the accounts right after the engine has looked at their file, and the sentences about it for the log and for
//! `check`. As long as the engine cannot write, the file and what is in force are two things, and what is said of one of them is
//! easily wrong for the other. So every sentence that depends on it is made of [`Facts`], here or in `tokens_left`, and claims
//! nothing that they do not say.

use super::file::{Account, Users};
use super::how_to_make_an_admin;
use super::note::Note;
use super::place::Place;
use super::refused::Refused;

pub(super) struct Facts<'a> {
    pub place: &'a Place,
    /// What the file holds. The next start begins with it.
    pub file: &'a Users,
    /// That, and what the start made of it.
    pub in_force: &'a Users,
    /// Why the start is not in the file. The engine goes on trying.
    pub why_not: Option<&'a Refused>,
    /// Something the command line did is not in the audit log yet.
    pub is_unrecorded: bool,
}

impl<'a> Facts<'a> {
    /// For whoever only reads the file.
    pub fn of_file(place: &'a Place, file: &'a Users) -> Self {
        Self { place, file, in_force: file, why_not: None, is_unrecorded: false }
    }

    /// About the accounts. What there is to say about the API tokens is in `tokens_left`.
    pub fn notes(&self) -> Vec<Note> {
        let mut said = Vec::new();
        if let (true, Some(Refused::NotRecorded(e))) = (self.is_unrecorded, self.why_not) {
            said.push(format!("what the command line did is not in the audit log yet, which cannot be written: {e}"));
        }
        said.extend(self.why_not.and_then(|why| self.not_in_the_file(why)));
        if !self.in_force.accounts.is_empty() && !self.in_force.has_admin() {
            said.push(format!("no account is an enabled admin. {}", how_to_make_an_admin(self.place.config_dir())));
        }
        said.into_iter().map(Note::warning).collect()
    }

    /// Why, and what to do. `None` when no account is missing and the next look puts the rest right.
    fn not_in_the_file(&self, why: &Refused) -> Option<String> {
        let is_there = |a: &Account| self.file.find(&a.name).is_some_and(|there| there.is_unchanged(a));
        let is_made = !self.in_force.accounts.iter().all(is_there);
        // the texts of a refusal are for a change that somebody asked for
        let (why, is_place) = match why {
            Refused::NotRecorded(e) => (format!("the audit log cannot be written: {e}"), false),
            Refused::Busy(lock) => (format!("another program holds {lock}"), false),
            why => (why.to_string(), true),
        };
        let what = match (is_made, is_place) {
            (true, _) => "the accounts made at the start are in memory only until the engine can keep them",
            (false, true) => "the engine cannot write the accounts",
            (false, false) => return None,
        };
        if !is_place {
            return Some(format!("{what}: {why}"));
        }
        let along = self.take_along();
        Some(format!("{what}: {why}. Set api.users_file in node.yaml to a file that the engine can write{along}"))
    }

    /// What else to do for whoever is told to name another file: it is empty, and nobody could sign in with an account of this one.
    pub fn take_along(&self) -> String {
        if self.file.accounts.is_empty() {
            return String::new();
        }
        format!(", and move {} there so that no account is lost", self.place.file().display())
    }
}
