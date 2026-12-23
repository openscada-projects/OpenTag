//! The engines the person saved: a name and an address each (`profiles.json`), and the token of each in the keychain.
//!
//! **A token belongs to the address it was saved for** (`token_origin`). It is not sent to another one: not after the address
//! was edited here or in the file, and not when the keychain could not delete it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use opentag_shared::sync::lock;
use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::secrets::Secrets;
use crate::store::Store;
use crate::BUNDLED;

/// Where an engine on this computer listens unless it was told otherwise.
const LOCAL: &str = "http://127.0.0.1:8080";

/// An entry of `profiles.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub name: String,
    /// `http(s)://host[:port]`
    pub base_url: String,
    /// The address its token was saved for; none has no token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token_origin: Option<String>,
}

impl Node {
    pub fn has_token(&self) -> bool {
        self.token_origin.as_ref() == Some(&self.base_url)
    }

    /// `http://` to another computer: whoever is on the way can read the token.
    pub fn cleartext(&self) -> bool {
        Url::parse(&self.base_url).is_ok_and(|url| url.scheme() == "http" && !is_here(&url))
    }
}

fn is_here(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// What the person fills in.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NodeInput {
    /// The entry to change; none adds one.
    pub id: Option<String>,
    pub name: String,
    pub base_url: String,
    /// A new token; empty keeps the one there is.
    pub token: String,
    /// Remove the token there is.
    pub clear_token: bool,
}

pub struct Nodes {
    list: Store<Vec<Node>>,
    secrets: Box<dyn Secrets>,
    /// The tokens the keychain gave, so that it is asked once. Locked while it is asked: it may show the person a question,
    /// and one at a time is enough. The list never waits for this.
    tokens: Mutex<HashMap<String, String>>,
}

impl Nodes {
    /// The saved engines, and what the person should know about their file. With `lonely` a new installation begins with an
    /// engine on this computer in the list, so that it is not empty.
    pub fn open(file: PathBuf, secrets: Box<dyn Secrets>, lonely: bool) -> (Self, Option<String>) {
        let local =
            Node { id: "local".into(), name: "This computer".into(), base_url: LOCAL.into(), token_origin: None };
        let first = if lonely { vec![local] } else { Vec::new() };
        let (list, notice) = Store::open(file, first, Vec::new());
        (Self { list, secrets, tokens: Mutex::default() }, notice)
    }

    pub fn all(&self) -> Vec<Node> {
        let mut list = self.list.get();
        list.retain(|n| n.id != BUNDLED);
        list
    }

    pub fn get(&self, id: &str) -> Result<Node, String> {
        self.all().into_iter().find(|n| n.id == id).ok_or_else(gone)
    }

    /// Release 1.0.1 kept the bundled engine in the list and its token in the keychain. Neither is used any more.
    pub fn forget_bundled(&self) {
        let mut list = self.list.edit();
        if list.iter().any(|n| n.id == BUNDLED) {
            list.retain(|n| n.id != BUNDLED);
            let _ = list.save().and_then(|()| self.forget(BUNDLED)); // tried again at the next start
        }
    }

    /// The token to send to the address of `node`. It may wait for the keychain.
    pub fn token(&self, node: &Node) -> Result<Option<String>, String> {
        if !node.has_token() {
            return Ok(None);
        }
        let mut tokens = lock(&self.tokens);
        if let Some(token) = tokens.get(&node.id) {
            return Ok(Some(token.clone()));
        }
        let token = self.secrets.get(&node.id).map_err(|e| format!("the keychain did not give the token ({e})"))?;
        if let Some(token) = &token {
            tokens.insert(node.id.clone(), token.clone());
        }
        Ok(token)
    }

    fn remember(&self, id: &str, token: &str) -> Result<(), String> {
        let mut tokens = lock(&self.tokens);
        self.secrets.set(id, token).map_err(|e| {
            format!("The keychain could not keep the token ({e}). Without a token here, the web UI asks for it.")
        })?;
        tokens.insert(id.to_owned(), token.to_owned());
        Ok(())
    }

    fn forget(&self, id: &str) -> Result<(), String> {
        let mut tokens = lock(&self.tokens);
        tokens.remove(id);
        self.secrets.delete(id).map_err(|e| format!("The keychain could not delete the token ({e})."))
    }

    /// Add or change an engine. The answer is something the person should know. It may wait for the keychain.
    pub fn save(&self, input: &NodeInput) -> Result<Option<String>, String> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err("Give the engine a name.".into());
        }
        let base_url = address(&input.base_url)?;
        let mut list = self.list.edit();
        let at = match &input.id {
            Some(id) => list.iter().position(|n| n.id == *id).ok_or_else(gone)?,
            None => list.len(),
        };
        if list.iter().enumerate().any(|(i, n)| i != at && n.name.to_lowercase() == name.to_lowercase()) {
            return Err(format!("There is an engine named {name:?} already."));
        }
        let is_new = at == list.len();
        if is_new {
            let id = new_id(&list);
            list.push(Node { id, name: String::new(), base_url: String::new(), token_origin: None });
        }
        let id = list[at].id.clone();
        list[at].name = name.to_owned();
        let moved = std::mem::replace(&mut list[at].base_url, base_url.clone()) != base_url;
        let had_token = list[at].token_origin.is_some();

        let token = input.token.trim();
        let drop_token = had_token && (moved || input.clear_token);
        if drop_token {
            // written before the keychain is touched: at no time does the file bind a new token to the old address
            list[at].token_origin = None;
            list.save()?;
        }
        if !token.is_empty() {
            self.remember(&id, token)?;
            list[at].token_origin = Some(base_url);
        }
        if let Err(e) = list.save() {
            if is_new {
                let _ = self.forget(&id);
            }
            return Err(e);
        }
        if !drop_token || !token.is_empty() {
            return Ok(None);
        }
        let deleted = self.forget(&id).err();
        if input.clear_token {
            return Ok(deleted);
        }
        Ok(Some("The token was removed because the address changed. Enter the token of the new engine.".into()))
    }

    /// The answer is something the person should know.
    pub fn delete(&self, id: &str) -> Result<Option<String>, String> {
        let mut list = self.list.edit();
        let at = list.iter().position(|n| n.id == id).ok_or_else(gone)?;
        let node = list.remove(at);
        list.save()?;
        let left = node.token_origin.and_then(|_| self.forget(id).err());
        Ok(left.map(|e| format!("{} is deleted. {e}", node.name)))
    }
}

fn gone() -> String {
    "This engine is not in the list any more.".into()
}

fn new_id(list: &[Node]) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    (now..).map(|n| format!("p{n:x}")).find(|id| list.iter().all(|n| n.id != *id)).expect("some number is free")
}

/// The address of an engine out of what was typed or copied, such as `http://192.0.2.10:8080/ui/#/tree` or `192.0.2.10:8080`.
fn address(typed: &str) -> Result<String, String> {
    let typed = typed.trim();
    // a parser takes the name in `localhost:8080` for a scheme
    let whole = if typed.contains("://") { typed.to_owned() } else { format!("http://{typed}") };
    let url = Url::parse(&whole).map_err(|e| format!("This is not an address ({e}). One looks like {LOCAL}."))?;
    if !["http", "https"].contains(&url.scheme()) {
        return Err(format!("The address begins with http:// or https://, not with {}:", url.scheme()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("The token goes into its own field, not into the address.".into());
    }
    if !["", "/ui"].contains(&url.path().trim_end_matches('/')) {
        return Err(format!("Give the address of the engine without the path {}.", url.path()));
    }
    Ok(url.origin().ascii_serialization())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::Memory;
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;

    /// A keychain that can be locked, and that counts how often it is asked.
    #[derive(Default, Clone)]
    struct Chain(Arc<(Memory, Mutex<(bool, u32)>)>);

    impl Chain {
        fn locked(&self, locked: bool) {
            lock(&self.0 .1).0 = locked;
        }
        fn asked(&self) -> u32 {
            lock(&self.0 .1).1
        }
        fn open(&self) -> Result<&Memory, String> {
            let mut state = lock(&self.0 .1);
            state.1 += 1;
            if state.0 {
                return Err("it is locked".into());
            }
            Ok(&self.0 .0)
        }
    }

    impl Secrets for Chain {
        fn get(&self, id: &str) -> Result<Option<String>, String> {
            self.open()?.get(id)
        }
        fn set(&self, id: &str, secret: &str) -> Result<(), String> {
            self.open()?.set(id, secret)
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            self.open()?.delete(id)
        }
    }

    fn open(dir: &Path, chain: &Chain) -> Nodes {
        let (nodes, notice) = Nodes::open(dir.join("profiles.json"), Box::new(chain.clone()), false);
        assert_eq!(notice, None);
        nodes
    }

    fn input(id: Option<&str>, name: &str, base_url: &str, token: &str) -> NodeInput {
        let (name, base_url, token) = (name.to_owned(), base_url.to_owned(), token.to_owned());
        NodeInput { id: id.map(str::to_owned), name, base_url, token, clear_token: false }
    }

    const A: &str = "http://192.0.2.1:8080";
    const B: &str = "http://192.0.2.2:8080";

    fn token(nodes: &Nodes, id: &str) -> Option<String> {
        nodes.token(&nodes.get(id).unwrap()).unwrap()
    }

    #[test]
    fn an_address_is_taken_out_of_what_was_copied() {
        for (typed, expected) in [
            (" http://127.0.0.1:8080/ ", "http://127.0.0.1:8080"),
            ("http://127.0.0.1:8080/ui/#/dashboard", "http://127.0.0.1:8080"),
            ("https://OpenTag.example:443", "https://opentag.example"),
            ("http://[::1]:8080", "http://[::1]:8080"),
            ("192.0.2.10:8080", "http://192.0.2.10:8080"),
            ("localhost:8080/ui/", "http://localhost:8080"),
            ("opentag.example", "http://opentag.example"),
        ] {
            assert_eq!(address(typed).unwrap(), expected);
        }
        for refused in [
            "ftp://x",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "http://u:p@host",
            "u:p@host",
            "http://h/other",
            "a b",
            "",
        ] {
            assert!(address(refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_token_that_travels_open_is_told() {
        let node = |url: &str| Node { id: "a".into(), name: "A".into(), base_url: url.into(), token_origin: None };
        for open in ["http://192.0.2.10:8080", "http://opentag.example"] {
            assert!(node(open).cleartext(), "{open}");
        }
        for fine in ["https://192.0.2.10", "http://127.0.0.1:8080", "http://localhost:8080", "http://[::1]:8080"] {
            assert!(!node(fine).cleartext(), "{fine}");
        }
    }

    #[test]
    fn a_token_is_in_the_keychain_and_not_in_the_file() {
        let (dir, chain) = (tempfile::tempdir().unwrap(), Chain::default());
        let nodes = open(dir.path(), &chain);
        assert_eq!(nodes.save(&input(None, " Plant A ", A, " s3cret ")), Ok(None));
        let file = fs::read_to_string(dir.path().join("profiles.json")).unwrap();
        assert!(file.contains("Plant A") && !file.contains("s3cret"), "{file}");

        let nodes = open(dir.path(), &chain); // the app is started again
        let node = nodes.all().remove(0);
        assert_eq!((node.name.as_str(), node.has_token()), ("Plant A", true));
        let before = chain.asked();
        for _ in 0..3 {
            assert_eq!(nodes.token(&node).unwrap().as_deref(), Some("s3cret"));
        }
        assert_eq!(chain.asked(), before + 1, "it is asked once");
        assert_eq!(nodes.delete(&node.id), Ok(None));
        assert_eq!(chain.get(&node.id), Ok(None));
        assert!(nodes.get(&node.id).is_err() && nodes.delete(&node.id).is_err());
    }

    #[test]
    fn a_token_never_follows_the_engine_to_another_address() {
        let (dir, chain) = (tempfile::tempdir().unwrap(), Chain::default());
        let nodes = open(dir.path(), &chain);
        nodes.save(&input(None, "A", A, "token of A")).unwrap();
        let id = nodes.all()[0].id.clone();
        let save = |name: &str, url: &str, token: &str| nodes.save(&input(Some(&id), name, url, token)).unwrap();
        // another name, or the same address in another spelling, changes nothing
        assert_eq!(save("A renamed", "http://192.0.2.1:8080/ui/", ""), None);
        assert_eq!(token(&nodes, &id).as_deref(), Some("token of A"));
        // another address does, and the person is told
        assert!(save("A", B, "").unwrap().contains("address changed"));
        assert_eq!((token(&nodes, &id), chain.get(&id)), (None, Ok(None)));
        // a token that comes with the new address is the one that is sent there
        assert_eq!(save("A", A, "another"), None);
        assert_eq!(token(&nodes, &id).as_deref(), Some("another"));
        // and one that is removed is gone
        let clear = NodeInput { clear_token: true, ..input(Some(&id), "A", A, "") };
        assert_eq!(nodes.save(&clear), Ok(None));
        assert_eq!((token(&nodes, &id), chain.get(&id)), (None, Ok(None)));
    }

    #[test]
    fn a_token_that_cannot_be_deleted_is_still_not_sent_elsewhere() {
        let (dir, chain) = (tempfile::tempdir().unwrap(), Chain::default());
        let nodes = open(dir.path(), &chain);
        nodes.save(&input(None, "A", A, "token of A")).unwrap();
        let id = nodes.all()[0].id.clone();
        chain.locked(true);
        assert!(nodes.save(&input(Some(&id), "A", B, "")).unwrap().is_some());
        chain.locked(false);
        assert_eq!(chain.get(&id).unwrap().as_deref(), Some("token of A"), "the keychain still has it");
        assert_eq!(token(&nodes, &id), None);
        // the file, edited by hand, does not send it there either
        let edited = format!(r#"[{{"id": "{id}", "name": "A", "base_url": "{B}", "token_origin": "{A}"}}]"#);
        fs::write(dir.path().join("profiles.json"), edited).unwrap();
        assert_eq!(token(&open(dir.path(), &chain), &id), None);
    }

    #[test]
    fn a_locked_keychain_loses_no_token_and_stops_nobody() {
        let (dir, chain) = (tempfile::tempdir().unwrap(), Chain::default());
        let nodes = open(dir.path(), &chain);
        nodes.save(&input(None, "A", A, "t")).unwrap();
        let nodes = open(dir.path(), &chain);
        chain.locked(true);
        let node = nodes.all().remove(0);
        assert!(node.has_token() && nodes.token(&node).unwrap_err().contains("locked"));
        // a token that cannot be kept is refused, not dropped without a word
        assert!(nodes.save(&input(None, "B", B, "t")).unwrap_err().contains("could not keep"));
        assert_eq!(nodes.all().len(), 1);
        assert_eq!(nodes.save(&input(None, "B", B, "")), Ok(None));
        // deleting works, and says what is left
        assert!(nodes.delete(&node.id).unwrap().unwrap().contains("could not delete the token"));
        assert_eq!(nodes.all().len(), 1);
    }

    #[test]
    fn what_was_filled_in_is_checked() {
        let (dir, chain) = (tempfile::tempdir().unwrap(), Chain::default());
        let nodes = open(dir.path(), &chain);
        nodes.save(&input(None, "Plant Ä", A, "")).unwrap();
        for (wrong, why) in [
            (input(None, "plant ä", B, ""), "already"),
            (input(None, " ", B, ""), "name"),
            (input(Some("nope"), "X", B, ""), "not in the list"),
            (input(None, "X", "no address", ""), "not an address"),
        ] {
            assert!(nodes.save(&wrong).unwrap_err().contains(why), "{wrong:?}");
        }
        assert_eq!(nodes.all().len(), 1);
    }

    #[test]
    fn the_list_begins_with_this_computer_unless_an_engine_is_bundled() {
        let dir = tempfile::tempdir().unwrap();
        let names = |lonely| {
            let nodes = Nodes::open(dir.path().join("profiles.json"), Box::<Memory>::default(), lonely).0;
            nodes.all().into_iter().map(|n| n.base_url).collect::<Vec<_>>()
        };
        assert_eq!(names(true), [LOCAL]);
        assert_eq!(names(false), [""; 0]);
    }

    #[test]
    fn the_bundled_engine_of_release_1_0_1_leaves_the_list_and_the_keychain() {
        let (dir, chain) = (tempfile::tempdir().unwrap(), Chain::default());
        let file = dir.path().join("profiles.json");
        let old = r#"[{"id": "local", "name": "This computer", "base_url": "http://127.0.0.1:8080"},
            {"id": "bundled", "name": "Engine on this computer", "base_url": "http://127.0.0.1:18765",
             "token_origin": "http://127.0.0.1:18765"}]"#;
        fs::write(&file, old).unwrap();
        chain.set(BUNDLED, "old").unwrap();
        let nodes = open(dir.path(), &chain);
        assert_eq!(nodes.all().len(), 1, "at once");
        nodes.forget_bundled();
        assert!(!fs::read_to_string(&file).unwrap().contains(BUNDLED));
        assert_eq!(chain.get(BUNDLED), Ok(None));
        let asked = chain.asked();
        nodes.forget_bundled();
        assert_eq!(chain.asked(), asked, "and nobody asks the keychain again");
    }
}
