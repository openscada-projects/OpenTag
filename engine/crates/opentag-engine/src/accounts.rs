//! The user accounts of a running engine (RFC 0005): what is in front of its API. The rules are in `opentag_core::accounts`, and what a
//! request needs is in `opentag_api`; here they are put together with the node.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use opentag_api::{Auth, Reach};
use opentag_core::accounts::{how_to_make_an_admin, Accounts, Cost, Note, Place};
use opentag_core::config::audit::AuditLog;
use opentag_core::config::ApiCfg;
use opentag_core::secrets;
use tokio::task::{spawn_blocking, JoinHandle};
use tracing::{error, warn};

/// How often the engine looks what the command line did to the accounts.
const LOOK_EVERY: Duration = Duration::from_secs(1);

pub fn open(config: &Path, api: &ApiCfg) -> Arc<Accounts> {
    let place = Place::new(config, api.users_file.as_deref());
    Arc::new(Accounts::open(place, api.manage_users, Cost::STANDARD))
}

/// Who may ask an API that listens at `address`. `secret` is what the program that started the engine signs in with.
pub fn auth(accounts: &Arc<Accounts>, address: SocketAddr, secret: Option<&str>) -> Arc<Auth> {
    let auth = Auth::new(accounts.clone(), Reach::of(address));
    Arc::new(match secret {
        Some(secret) => auth.with_desktop(secret),
        None => auth,
    })
}

/// The accounts that the engine makes itself when it starts, of the API tokens and of `OPENTAG_ADMIN_PASSWORD`. What there is to say
/// about it goes into the log.
pub async fn make_those_of_the_start(accounts: &Arc<Accounts>, api: &ApiCfg, audit: &Arc<AuditLog>) {
    let (accounts, api, audit) = (accounts.clone(), api.clone(), audit.clone());
    let start = spawn_blocking(move || {
        let record = |actor: &_, change: &_| audit.record(actor, change).map(drop).map_err(|e| e.to_string());
        let notes = accounts.start(&api, &secrets::value, &record);
        notes.iter().for_each(Note::log);
    });
    if let Err(e) = start.await {
        error!(error = %e, "accounts.start_failed");
    }
}

/// An API on the network that nobody can sign in to answers next to nothing. The engine reads its PLCs all the same.
pub fn warn_when_locked(accounts: &Accounts, address: SocketAddr, config: &Path) {
    let now = accounts.overview();
    if Reach::of(address) == Reach::Network && now.accounts == 0 && now.problem.is_none() {
        let how = how_to_make_an_admin(config);
        let detail = format!(
            "there is no user account, so the API is locked: over the network it answers /health and /metrics only. {how}, or open \
             the web UI there at http://localhost:{}",
            address.port()
        );
        warn!(bind = %address.ip(), detail, "api.no_accounts");
    }
}

/// Takes over what the command line did to the accounts, once a second, and ends what belongs to those that changed.
pub fn watch(auth: Arc<Auth>, audit: Arc<AuditLog>) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let (auth, audit) = (auth.clone(), audit.clone());
            if let Err(e) = spawn_blocking(move || auth.refresh(&audit)).await {
                error!(error = %e, "accounts.refresh_failed");
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    })
}

/// Who may write to a PLC at this moment, for the last look before a write is sent (RFC 0005 section 6): an account that is enabled, has
/// the role it had and does not have to choose its password. `is_child`: the program that started the engine is an admin as well.
#[cfg(feature = "writes")]
pub fn people(accounts: Arc<Accounts>, is_child: bool) -> opentag_core::writes::service::People {
    Arc::new(move |who| {
        if who.name == opentag_api::DESKTOP {
            return is_child && who.role == opentag_core::config::Role::Admin.as_str();
        }
        let account = accounts.find(&who.name);
        account.is_some_and(|now| now.enabled && !now.change_password && now.role.as_str() == who.role)
    })
}

#[cfg(all(test, feature = "writes"))]
mod tests {
    use super::*;
    use opentag_core::accounts::{By, NewAccount, Patch};
    use opentag_core::config::{ManageUsers, Role};
    use opentag_core::writes::service::Principal;

    #[test]
    fn a_write_needs_an_account_that_is_enabled_and_has_its_role_and_a_password_of_its_own() {
        let dir = std::env::temp_dir().join(format!("opentag-people-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let accounts = Arc::new(Accounts::open(Place::new(&dir, None), ManageUsers::Api, Cost::FOR_TESTS));
        let by = By::CommandLine { user: "root", now: chrono::Utc::now() };
        for (name, role) in [("ada", Role::Admin), ("olga", Role::Operator)] {
            let password = "a long password".into();
            let new = NewAccount { name: name.into(), role, password, change_password: Some(false) };
            accounts.create(&by, &new, &|_, _| Ok(())).unwrap();
        }
        let people = people(accounts.clone(), false);
        let may = |name: &str, role: &str| {
            people(&Principal { name: name.into(), role: role.into(), client: "192.0.2.7".into() })
        };
        assert!(may("olga", "operator") && may("ada", "admin"));
        assert!(
            !may("olga", "admin") && !may("ada", "operator") && !may("omar", "operator") && !may("desktop", "admin")
        );
        for (patch, may_then) in [
            (Patch { role: Some(Role::Viewer), ..Patch::default() }, false),
            (Patch { role: Some(Role::Operator), ..Patch::default() }, true),
            (Patch { enabled: Some(false), ..Patch::default() }, false),
            (Patch { enabled: Some(true), change_password: Some(true), ..Patch::default() }, false),
            (Patch { change_password: Some(false), ..Patch::default() }, true),
        ] {
            accounts.change(&by, "olga", &patch, &|_, _| Ok(())).unwrap();
            assert_eq!(may("olga", "operator"), may_then, "{:?} {:?}", patch.role, patch.enabled);
        }
        accounts.delete(&by, "olga", &|_, _| Ok(())).unwrap();
        assert!(!may("olga", "operator"));

        let of_a_child = super::people(accounts, true);
        let desktop = |role: &str| Principal { name: "desktop".into(), role: role.into(), client: "127.0.0.1".into() };
        assert!(of_a_child(&desktop("admin")) && !of_a_child(&desktop("operator")));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
