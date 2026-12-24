//! The user accounts of a **real** `opentag-engine run` (RFC 0005): what it makes of the API tokens and of `OPENTAG_ADMIN_PASSWORD`
//! when it starts, that it runs without any account, and that a change ends what belongs to the account, also when the command line
//! makes it: its session, and the PLC writes that wait for it. The rules of the accounts are tested in `opentag-core`, those of the
//! API in `opentag-api`. Simulated devices only.

use std::io::Write as _;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

mod common;
use common::{password, until, Node};

const ENGINE: &str = env!("CARGO_BIN_EXE_opentag-engine");
const USERS: &str = "cfg/users.json";

/// A node without a channel and without an account.
fn nobody(name: &str) -> Node {
    let node = Node::prepare_channels(name, json!([]));
    std::fs::remove_file(node.dir.join(USERS)).unwrap();
    node
}

/// `opentag-engine user ARGS`, with a password on its input.
fn user(node: &Node, args: &[&str], password: &str) {
    let mut command = Command::new(ENGINE);
    command.arg("user").args(args).arg("--config").arg(node.dir.join("cfg")).env("SUDO_USER", "carl");
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().unwrap();
    // a command that asks for none does not read it
    let _ = child.stdin.take().unwrap().write_all(password.as_bytes());
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// `POST /api/v1/login`: the status, and the answer.
fn login(node: &Node, name: &str, password: &str) -> (u16, Value) {
    let body = json!({"name": name, "password": password});
    node.try_http("POST", "/api/v1/login", None, &[], Some(&body)).unwrap()
}

/// `GET path` with this session.
fn get_in(node: &Node, session: &str, path: &str) -> (u16, Value) {
    node.try_http("GET", path, None, &[("X-OpenTag-Session", session.to_string())], None).unwrap()
}

/// What the notes of the accounts in the engine's log say.
fn notes(node: &Node) -> String {
    node.logged("accounts").iter().map(|line| format!("{}\n", line["detail"].as_str().unwrap())).collect()
}

/// Such a node did not start before. It goes on reading its PLCs, and tells the network nothing.
#[cfg(unix)]
#[test]
fn an_engine_on_the_network_without_an_account_runs_and_is_locked() {
    let mut node = nobody("locked");
    node.change_yaml("bind: 127.0.0.1", "bind: 0.0.0.0");
    node.start();
    for path in ["/api/v1/channels", "/api/v1/status", "/api/v1/whoami"] {
        let (code, refused) = node.try_http("GET", path, None, &[], None).unwrap();
        assert_eq!((code, &refused["reason"]), (403, &json!("no_accounts")), "{path}");
    }
    let info = node.try_http("GET", "/api/v1/auth-info", None, &[], None).unwrap().1;
    assert_eq!((&info["open"], &info["first_login"]), (&json!(false), &json!("here")));
    let said = node.logged("api.no_accounts");
    assert_eq!((said.len(), &said[0]["level"], &said[0]["bind"]), (1, &json!("warning"), &json!("0.0.0.0")));
    let how = said[0]["detail"].as_str().unwrap();
    assert!(how.contains("the API is locked") && how.contains("opentag-engine user add <name> --role admin"), "{how}");
    assert!(how.contains(&format!("or open the web UI there at http://localhost:{}", node.port)), "{how}");
    let started = &node.logged("api_started")[0];
    assert_eq!((&started["open_mode"], &started["accounts"]), (&json!(false), &json!(0)));

    // an account that the command line makes opens it, without a restart
    user(&node, &["add", "anna", "--role", "admin", "--password-stdin"], "a long password");
    until("the engine to know anna", 10, || login(&node, "anna", "a long password").0 == 200);

    // where only the command line makes accounts, nobody is sent to the web UI
    let mut node = nobody("locked-by-hand");
    node.change_yaml("bind: 127.0.0.1", "bind: 0.0.0.0\n  manage_users: command_line");
    node.start();
    let said = node.logged("api.no_accounts")[0]["detail"].to_string();
    assert!(said.contains("opentag-engine user add <name> --role admin") && !said.contains("web UI"), "{said}");

    // nor where it cannot be recorded who made one
    let mut node = nobody("locked-no-audit");
    node.change_yaml("bind: 127.0.0.1", "bind: 0.0.0.0");
    std::fs::create_dir(node.dir.join("audit.jsonl")).unwrap();
    node.start();
    let said = node.logged("api.no_accounts")[0]["detail"].to_string();
    assert!(said.contains("opentag-engine user add <name> --role admin") && !said.contains("web UI"), "{said}");
}

#[test]
fn an_engine_for_this_computer_without_an_account_only_reads() {
    let mut node = nobody("open");
    node.start();
    assert_eq!(node.try_http("GET", "/api/v1/channels", None, &[], None).unwrap().0, 200);
    let (code, refused) = node.try_http("POST", "/api/v1/reload", None, &[], None).unwrap();
    assert_eq!((code, &refused["reason"]), (403, &json!("no_accounts")));
    let started = &node.logged("api_started")[0];
    assert_eq!((&started["open_mode"], &started["accounts"]), (&json!(true), &json!(0)));
    assert!(node.logged("api.no_accounts").is_empty());

    user(&node, &["add", "anna", "--role", "admin", "--password-stdin"], "a long password");
    until("nobody to read any more", 10, || {
        node.try_http("GET", "/api/v1/channels", None, &[], None).unwrap().0 == 401
    });
}

/// An update: everybody goes on with the token they have, as their password.
#[test]
fn the_tokens_of_before_are_accounts_after_the_first_start() {
    let mut node = nobody("tokens");
    let tokens = "  tokens:\n    - {name: line 1, role: operator, token_env: OF_LINE_1}\n    - {name: wall, role: viewer, token_env: OF_WALL}\nwrites:";
    node.change_yaml("  audit_log:", "  token_env: OF_ADMIN\n  audit_log:");
    node.add_yaml("writes:\n  enabled: false\n");
    node.change_yaml("writes:", tokens);
    node.set_env("OF_ADMIN", "the-token");
    node.set_env("OF_LINE_1", "short");
    node.start();

    for (name, token, role) in [("admin", "the-token", "admin"), ("line-1", "short", "operator")] {
        let (code, who) = login(&node, name, token);
        assert_eq!((code, &who["role"], &who["change_password"]), (200, &json!(role), &json!(false)), "{who}");
    }
    let info = node.try_http("GET", "/api/v1/auth-info", None, &[], None).unwrap().1;
    assert_eq!((&info["accounts"], &info["tokens_are_passwords"]), (&json!(true), &json!(true)));
    // each has a line of its own in the log: what it is called now, which one has no secret, and what is left to do
    let said = notes(&node);
    assert!(said.contains(r#"the API token "default" is the account admin now (admin)"#), "{said}");
    assert!(said.contains(r#"the API token "line 1" is the account line-1 now (operator)"#), "{said}");
    assert!(
        said.contains(
            r#"the API token "wall" has no account. It gets one at the first start of the engine with OF_WALL set"#
        ),
        "{said}"
    );
    assert!(said.contains(r#"the API tokens, but for "wall", are accounts now"#), "{said}");
    assert!(said.contains(r#"take api.token_env and "line 1" of api.tokens out of node.yaml"#), "{said}");
    assert!(said.contains("unset OF_ADMIN and OF_LINE_1") && !said.contains("OF_LINE_1 and OF_WALL"), "{said}");
    let log = std::fs::read_to_string(node.dir.join("engine.log")).unwrap();
    assert!(!log.contains("the-token") && !log.contains("$argon2"), "never with a secret");
    let entries = node.audit_lines();
    let made = entries.iter().filter(|line| line["action"] == "user.create");
    let made: Vec<Value> = made.map(|line| json!([line["who"], line["target"]])).collect();
    assert_eq!(made, [json!(["engine", "admin"]), json!(["engine", "line-1"])]);

    // each once only: a deleted account does not come back, and the token that had no secret is an account as soon as it has one
    user(&node, &["remove", "line-1"], "");
    node.stop();
    node.set_env("OF_WALL", "of the wall");
    node.start();
    assert_eq!(login(&node, "line-1", "short").0, 401);
    for (name, token) in [("wall", "of the wall"), ("admin", "the-token")] {
        assert_eq!(login(&node, name, token).0, 200, "{name}");
    }
    assert!(notes(&node).contains("take api.token_env and api.tokens out of node.yaml"), "{}", notes(&node));
    let left = std::fs::read_to_string(node.dir.join("cfg/users.json")).unwrap();
    let tokens = serde_json::from_str::<Value>(&left).unwrap()["tokens"].clone();
    assert_eq!(tokens, json!({"default": "admin", "line 1": "line-1", "wall": "wall"}));
}

/// For a container, whose environment is all there is.
#[test]
fn a_password_in_the_environment_makes_an_admin_when_there_is_none() {
    let mut node = nobody("admin");
    node.set_env("OPENTAG_ADMIN_PASSWORD", "out of the environment");
    node.start();
    let (code, admin) = login(&node, "admin", "out of the environment");
    assert_eq!((code, &admin["role"], &admin["change_password"]), (200, &json!("admin"), &json!(false)));
    assert!(
        notes(&node).contains("the account admin has the password of OPENTAG_ADMIN_PASSWORD now"),
        "{}",
        notes(&node)
    );

    // not when there is one, whatever it is called
    let mut node = Node::prepare_channels("admin-there", json!([]));
    node.set_env("OPENTAG_ADMIN_PASSWORD", "out of the environment");
    node.start();
    assert_eq!(login(&node, "admin", "out of the environment").0, 401);
    assert_eq!(login(&node, "ada", &password("ada")).0, 200);
}

/// The command line cannot write to the audit log of a running engine: it says in `users.json` what it did.
#[test]
fn what_the_command_line_does_ends_sessions_and_is_audited_by_the_engine() {
    let mut node = Node::prepare_channels("cli", json!([]));
    node.start();
    let ends = |commands: &[&[&str]], who: &str, input: &str| {
        // the engine may have seen the account disabled, and not yet that it is enabled again
        let mut session = None;
        until("the login", 10, || {
            session = login(&node, who, input).1["session"].as_str().map(str::to_string);
            session.is_some()
        });
        let session = session.unwrap();
        assert_eq!(get_in(&node, &session, "/api/v1/channels").0, 200);
        let other = node.session("ada").unwrap();
        commands.iter().for_each(|args| user(&node, args, "a new password"));
        until("the session to end", 10, || get_in(&node, &session, "/api/v1/whoami").0 == 401);
        assert_eq!(get_in(&node, &session, "/api/v1/whoami").1["reason"], "session_ended");
        assert_eq!(get_in(&node, &other, "/api/v1/whoami").0, 200, "that of somebody else goes on");
    };
    ends(&[&["role", "olga", "viewer"]], "olga", &password("olga"));
    ends(&[&["password", "olga", "--password-stdin", "--keep-password"]], "olga", &password("olga"));
    // both before the engine looks again, most times
    ends(&[&["disable", "olga"], &["enable", "olga"]], "olga", "a new password");
    ends(&[&["disable", "olga"]], "olga", "a new password");
    ends(&[&["remove", "vera"]], "vera", &password("vera"));

    let of_users = || -> Vec<Value> { node.audit_lines().into_iter().filter(|line| line["via"] == "cli").collect() };
    let lines = of_users();
    let said: Vec<Value> = lines.iter().map(|line| json!([line["action"], line["who"], line["target"]])).collect();
    assert_eq!(
        said,
        [
            json!(["user.change", "carl", "olga"]),
            json!(["user.password", "carl", "olga"]),
            json!(["user.change", "carl", "olga"]),
            json!(["user.change", "carl", "olga"]),
            json!(["user.change", "carl", "olga"]),
            json!(["user.delete", "carl", "vera"])
        ]
    );
    assert!(node.audit_verify(), "one chain, whoever changed the accounts");
    let users: Value = serde_json::from_str(&std::fs::read_to_string(node.dir.join(USERS)).unwrap()).unwrap();
    assert!(users.get("done_by_command_line").is_none(), "{users}");

    // also what it did while there was no engine
    node.stop();
    user(&node, &["enable", "olga"], "");
    node.start();
    until("the engine to say so", 10, || of_users_in(&node) == 7);
    assert_eq!(login(&node, "olga", "a new password").0, 200);
}

fn of_users_in(node: &Node) -> usize {
    node.audit_lines().iter().filter(|line| line["via"] == "cli").count()
}

/// They sit in the queue, and somebody else could approve them days after their author has left.
#[cfg(feature = "writes")]
mod writes {
    use super::*;

    const TANK: &str = "Plant/Tank";

    /// A simulated tank with a tag that needs two people and one that needs a second look.
    fn node(name: &str) -> Node {
        let grant = |confirm: &str| json!({"roles": ["operator", "admin"], "interfaces": ["rest"], "min": 0, "max": 100, "confirm": confirm});
        let tag = |name: &str, confirm: &str| json!({"name": name, "address": "CONST(10.0)", "dtype": "float64", "write": grant(confirm)});
        let channels = json!([{"name": "Plant", "devices": [{"id": TANK, "channel": "Plant", "name": "Tank",
            "driver": "simulator", "host": "sim", "port": 0, "scan_ms": 200, "min_scan_ms": 100,
            "writes": {"enabled": true, "identity": "none"},
            "tags": [tag("Two", "two_person"), tag("One", "single")]}]}]);
        let project = json!({"version": 2, "revision": 1, "name": "x", "channels": channels});
        Node::with_project(name, project, true)
    }

    /// Asks for a write as `who`: its id, and the token of a preview.
    fn ask(node: &Node, who: &str, key: &str, tag: &str) -> (String, Value) {
        let (code, asked) = node.request(who, key, TANK, tag, json!(20.0));
        assert!(matches!(code, 200 | 202), "{asked}");
        (asked["request_id"].as_str().unwrap().to_string(), asked["token"].clone())
    }

    fn state(node: &Node, id: &str) -> Value {
        let all = node.http("GET", "/api/v1/writes", "ada", None).1;
        let mine = all["items"].as_array().unwrap().iter().find(|item| item["request_id"] == id);
        mine.map_or(Value::Null, |item| item["state"].clone())
    }

    #[test]
    fn the_writes_that_wait_go_with_the_account_that_asked_for_them() {
        let node = node("cancelled");
        let patch = |who: &str, body: Value| {
            let (code, answer) = node.http("PATCH", &format!("/api/v1/users/{who}"), "ada", Some(&body));
            assert_eq!(code, 200, "{answer}");
            node.forget_session(who);
        };
        let changes = [
            (json!({"enabled": false}), json!({"enabled": true})),
            (json!({"role": "viewer"}), json!({"role": "operator"})),
            (
                json!({"password": "from somebody else"}),
                json!({"password": password("olga"), "change_password": false}),
            ),
            (json!(null), json!(null)),
        ];
        let (of_omar, _) = ask(&node, "omar", "omar", "Two");
        for (n, (change, back)) in changes.iter().enumerate() {
            let (pending, _) = ask(&node, "olga", &format!("p{n}"), "Two");
            let (previewed, _) = ask(&node, "olga", &format!("s{n}"), "One");
            if change.is_null() {
                assert_eq!(node.http("DELETE", "/api/v1/users/OLGA", "ada", None).0, 200);
            } else {
                patch("OLGA", change.clone());
                node.forget_session("olga");
            }
            for id in [&pending, &previewed] {
                assert_eq!(state(&node, id), "cancelled", "{change}");
                let line = node
                    .audit_lines()
                    .into_iter()
                    .find(|l| l["action"] == "write.cancelled" && l["detail"]["request_id"] == **id);
                let line = line.expect("it is audited");
                assert_eq!(
                    (&line["who"], &line["detail"]["reason"]),
                    (&json!("olga"), &json!("the account was changed or deleted"))
                );
            }
            let (code, refused) = node.http("POST", &format!("/api/v1/writes/{pending}/approve"), "ada", None);
            assert_eq!((code, &refused["reason"]), (409, &json!("write.state")), "{refused}");
            if !change.is_null() {
                patch("olga", back.clone());
            }
        }
        assert_eq!(state(&node, &of_omar), "pending", "what somebody else asked for still waits");
        assert_eq!(node.value(TANK, "Two"), json!(10.0));

        // the command line cancels as well
        user(&node, &["disable", "omar"], "");
        until("the write of omar to be cancelled", 10, || state(&node, &of_omar) == "cancelled");
        assert_eq!(node.http("POST", &format!("/api/v1/writes/{of_omar}/approve"), "ada", None).0, 409);
        // also when it lets them in again before the engine has looked
        user(&node, &["enable", "omar"], "");
        node.forget_session("omar");
        until("omar to be let in again", 10, || login(&node, "omar", &password("omar")).0 == 200);
        let (of_omar, _) = ask(&node, "omar", "again", "Two");
        for command in ["disable", "enable"] {
            user(&node, &[command, "omar"], "");
        }
        until("the write of omar to be cancelled", 10, || state(&node, &of_omar) == "cancelled");
        assert!(node.audit_verify());
    }

    /// Whoever chooses another password for themselves is the same person.
    #[test]
    fn a_write_waits_on_when_its_author_changes_their_own_password() {
        let node = node("own");
        let (id, _) = ask(&node, "olga", "k", "Two");
        let own = json!({"current": password("olga"), "new": "my own long one"});
        assert_eq!(node.http("PUT", "/api/v1/account/password", "olga", Some(&own)).0, 200);
        let (code, done) = node.http("POST", &format!("/api/v1/writes/{id}/approve"), "ada", None);
        assert_eq!((code, &done["state"], &done["approver"]), (200, &json!("written"), &json!("ada")), "{done}");
        assert_eq!(node.value(TANK, "Two"), json!(20.0));
    }

    /// The one who made it, or anybody who saw that, knows its password.
    #[test]
    fn an_account_that_has_to_choose_its_password_asks_for_no_write_and_approves_none() {
        let node = node("choose");
        let new = json!({"name": "eve", "role": "operator", "password": password("eve")});
        assert_eq!(node.http("POST", "/api/v1/users", "ada", Some(&new)).0, 201);
        let (code, refused) = node.request("eve", "e", TANK, "One", json!(20.0));
        assert_eq!((code, &refused["reason"]), (403, &json!("change_password")));
        let (id, _) = ask(&node, "olga", "k", "Two");
        let (code, refused) = node.http("POST", &format!("/api/v1/writes/{id}/approve"), "eve", None);
        assert_eq!((code, &refused["reason"]), (403, &json!("change_password")));
        assert_eq!(node.value(TANK, "Two"), json!(10.0));
    }

    /// Two ways to write one name are one person, also for the two-person rule.
    #[test]
    fn a_name_in_another_case_is_the_same_principal() {
        let node = node("case");
        let (id, _) = ask(&node, "olga", "k", "Two");
        let (code, signed_in) = login(&node, "OLGA", &password("olga"));
        assert_eq!((code, &signed_in["name"]), (200, &json!("olga")));
        let session = [("X-OpenTag-Session", signed_in["session"].as_str().unwrap().to_string())];
        let approve = format!("/api/v1/writes/{id}/approve");
        let (code, refused) = node.try_http("POST", &approve, None, &session, None).unwrap();
        assert_eq!((code, &refused["reason"]), (403, &json!("write.same_principal")), "{refused}");
        // and somebody who takes the name over does not get what is left of its author
        assert_eq!(node.http("DELETE", "/api/v1/users/olga", "ada", None).0, 200);
        node.forget_session("olga");
        let again = json!({"name": "OLGA", "role": "operator", "password": password("olga"), "change_password": false});
        assert_eq!(node.http("POST", "/api/v1/users", "ada", Some(&again)).0, 201);
        assert_eq!(state(&node, &id), "cancelled");
        assert_eq!(node.http("POST", &approve, "ada", None).0, 409);
    }
}
