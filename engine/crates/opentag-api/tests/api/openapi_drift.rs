//! Does the API do what its contract (`api/openapi.json`) says, and does the contract have what the API does?
//!
//! The contract is a committed file, edited by hand together with the routes. In one direction the router is asked for
//! every operation of the contract; in the other the sources are read for their `.route("<path>", …)`, because a router
//! does not list its routes.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use opentag_core::accounts::Refused;
use opentag_core::config::{DType, Scale, Tag};
use serde_json::{json, Value};

use crate::client::{people, Api, Dir, ADMIN, VIEWER};
use crate::engine::Engine;

/// Served, and not part of the contract: the files of the web UI.
const NOT_DOCUMENTED: [&str; 4] = ["/", "/ui", "/ui/", "/ui/{}"];

const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

pub fn contract() -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../api/openapi.json");
    let contract: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(contract["openapi"].as_str().is_some_and(|v| v.starts_with("3.")), "not an OpenAPI 3 document");
    contract
}

/// `method path` of every operation of the contract, with the parameters as the contract writes them.
fn documented() -> Vec<(&'static str, String)> {
    let contract = contract();
    let mut operations = Vec::new();
    for (path, item) in contract["paths"].as_object().unwrap() {
        operations.extend(METHODS.iter().filter(|m| item.get(**m).is_some()).map(|m| (*m, path.clone())));
    }
    assert!(operations.len() > 60, "{}", operations.len());
    operations
}

/// The path with `with` for each of its parameters, `{name}` and `{*name}`.
fn fill(path: &str, with: &str) -> String {
    let mut parts = path.split('{');
    let mut filled = parts.next().unwrap().to_string();
    for part in parts {
        filled.push_str(with);
        filled.push_str(part.split_once('}').unwrap().1);
    }
    filled
}

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path.extension().is_some_and(|e| e == "rs") {
            found.push(path);
        }
    }
}

/// `method path` of every route in the sources, with `{}` for each parameter. A path that takes the rest of a URL
/// (`{*path}`) is left to the handler behind it: it has no methods here.
fn routed() -> BTreeSet<(&'static str, String)> {
    let mut files = Vec::new();
    sources(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
    let mut routes = BTreeSet::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let code = text.split("#[cfg(test)]").next().unwrap();
        for route in code.split(".route(").skip(1) {
            let literal = route.trim_start().strip_prefix('"');
            let (path, handlers) = literal
                .and_then(|route| route.split_once('"'))
                .unwrap_or_else(|| panic!("{}: a route without its path written out", file.display()));
            let handlers = &handlers[..closing(handlers)];
            let mut methods: Vec<_> = METHODS.into_iter().filter(|m| routes_to(handlers, m)).collect();
            if path.contains("{*") {
                methods = vec![""];
            }
            assert!(!methods.is_empty(), "{}: {path} has no method", file.display());
            routes.extend(methods.into_iter().map(|method| (method, fill(path, "{}"))));
        }
    }
    assert!(routes.len() > 60, "{}", routes.len());
    routes
}

/// Where the call ends whose arguments go on with `text`.
fn closing(text: &str) -> usize {
    let mut open = 1;
    let end = text.char_indices().find(|(_, c)| {
        open += i32::from(*c == '(') - i32::from(*c == ')');
        open == 0
    });
    end.unwrap().0
}

fn routes_to(handlers: &str, method: &str) -> bool {
    let call = format!("{method}(");
    handlers.match_indices(&call).any(|(at, _)| handlers[..at].ends_with([' ', '.', '\n']))
}

/// The answer to an operation nobody serves is the 404 of the router, or a 405. Not always: `/streams/_status` without a route
/// of its own is asked for as the stream `_status`. So the sources must have a route too; those of a device take the rest of the
/// path apart themselves, and one they do not know is for them a part of the device's name.
#[tokio::test]
async fn the_api_serves_every_operation_of_the_contract() {
    let project = json!({"version": 2, "channels": [{"name": "x", "devices": [
        {"id": "x/x", "channel": "x", "name": "x", "driver": "simulator", "host": "192.0.2.1", "port": 1, "tags": []}]}]});
    let routed = routed();
    let mut missing = Vec::new();
    for (method, path) in documented() {
        // only a node with a write pipeline has these, and only in a build that can write: the sources have to do
        if path.starts_with("/api/v1/writes") {
            if !routed.contains(&(method, fill(&path, "{}"))) {
                missing.push(format!("{method} {path}: no route in the sources"));
            }
            continue;
        }
        if !path.contains("{device_id}") && !routed.contains(&(method, fill(&path, "{}"))) {
            missing.push(format!("{method} {path}: no route in the sources"));
        }
        let d = Dir::with_project(&project, "instance: t\n");
        let a = Api::of(Arc::new(Engine::default()), &d);
        let of_a_device = path.replace("{device_id}", "x/x");
        let answer = a.ask(&method.to_uppercase(), &fill(&of_a_device, "x")).by(ADMIN).await;
        let detail = answer.body["detail"].as_str().unwrap_or_default();
        let nobody = answer.status == 404 && (detail == "Not Found" || detail.contains("'x/x/"));
        if nobody || answer.status == 405 {
            missing.push(format!("{method} {path}: {}", answer.status));
        }
    }
    assert!(missing.is_empty(), "in api/openapi.json, and not served: {missing:#?}");
}

/// Where a viewer is refused for the role, the contract has `role` among the reasons of the 403, and nowhere else.
#[tokio::test]
async fn the_contract_says_which_operations_need_a_role() {
    let contract = contract();
    let people = people();
    let mut wrong = Vec::new();
    for (method, path) in documented() {
        // the pipeline refuses for the role too, and a build without it has none of these
        if path.starts_with("/api/v1/writes") {
            continue;
        }
        // everybody may read what a device has said it is; to ask it again takes an admin
        let query = if path.ends_with("/identity") { "?refresh=true" } else { "" };
        // a session of its own for each: one of the operations signs out
        let a = Api::bare(Arc::new(Engine::default()), people.clone());
        let asked = fill(&path.replace("{device_id}", "x/x"), "x") + query;
        let answer = a.ask(&method.to_uppercase(), &asked).by(VIEWER).await;
        let refused = answer.body["reason"] == "role";
        let reasons = contract["paths"][&path][method]["responses"]["403"]["description"].as_str().unwrap_or_default();
        if refused != reasons.contains("`role`") {
            wrong.push(format!("{method} {path}: refused for the role: {refused}, the contract: {reasons:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn the_contract_has_every_route_of_the_api() {
    let documented: BTreeSet<_> = documented().into_iter().map(|(method, path)| (method, fill(&path, "{}"))).collect();
    let paths: BTreeSet<_> = documented.iter().map(|(_, path)| path).collect();
    let known = |(method, path): &(&str, String)| {
        NOT_DOCUMENTED.contains(&path.as_str())
            || if method.is_empty() { paths.contains(path) } else { documented.contains(&(*method, path.clone())) }
    };
    let missing: Vec<_> = routed().into_iter().filter(|route| !known(route)).collect();
    assert!(missing.is_empty(), "served, and not in api/openapi.json (add them): {missing:#?}");
}

/// Every list of dtypes in the contract is the list the engine accepts (`DType::ALL`), in the same order (D-470).
#[test]
fn every_dtype_enum_in_the_contract_is_the_engines_list() {
    fn walk(v: &Value, at: &str, found: &mut Vec<(String, Vec<String>)>) {
        match v {
            Value::Object(o) => {
                if let Some(Value::Array(items)) = o.get("enum") {
                    let names: Vec<String> = items.iter().filter_map(|i| i.as_str().map(str::to_string)).collect();
                    if names.iter().any(|n| n == "float64") && names.iter().any(|n| n == "uint16") {
                        found.push((at.to_string(), names));
                    }
                }
                for (k, child) in o {
                    walk(child, &format!("{at}/{k}"), found);
                }
            }
            Value::Array(a) => a.iter().enumerate().for_each(|(i, c)| walk(c, &format!("{at}/{i}"), found)),
            _ => {}
        }
    }
    let want: Vec<String> = DType::ALL.iter().map(|d| d.as_str().to_string()).collect();
    let mut found = Vec::new();
    walk(&contract(), "", &mut found);
    assert!(found.len() >= 4, "{}", found.len());
    for (at, names) in found {
        assert_eq!(names, want, "{at}");
    }
}

/// A tag in the contract has the keys a tag of the model has (D-471 added `array`): what the engine writes for a
/// tag with everything set is accepted by `ConfigTag`, `ConfigTagPut` and `ConfigTagPatch`, and the catalogue entry
/// documents `arrays` (`opentag-drivers/tests/array_matrix.rs` checks that every entry carries it).
#[test]
fn a_tag_of_the_contract_has_the_keys_of_the_model() {
    let schemas = contract()["components"]["schemas"].take();
    let tag = Tag {
        array: Some(vec![2, 3]),
        scale: Some(Box::new(Scale::default())),
        scan_ms: Some(500),
        description: Some("d".into()),
        ..Tag::new("T", "400001", DType::Int16)
    };
    let written = serde_json::to_value(&tag).unwrap();
    assert_eq!(written["array"], json!([2, 3]));
    for schema in ["ConfigTag", "ConfigTagPut", "ConfigTagPatch"] {
        let properties = &schemas[schema]["properties"];
        for key in written.as_object().unwrap().keys() {
            assert!(!properties[key].is_null(), "{schema} has no {key:?}: the model writes it");
        }
    }
    assert_eq!(schemas["DriverEntry"]["properties"]["arrays"]["type"], "boolean");
}

#[test]
fn the_contract_has_every_reason_why_no_account_can_be_changed() {
    let why = String::new;
    let all =
        [Refused::CommandLineOnly, Refused::ReadOnly(why()), Refused::Unreadable(why()), Refused::NotRecorded(why())];
    let of_the_list = &contract()["components"]["schemas"]["UserList"]["properties"]["reason"]["enum"];
    assert_eq!(*of_the_list, json!(all.map(|refused| refused.reason())));
}
