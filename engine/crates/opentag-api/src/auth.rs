//! Who asks, and who may go on (RFC 0005 sections 2 and 3).
//!
//! The accounts are [`Accounts`] of `opentag_core`; here is what the API makes of them:
//!
//! - `credentials` is what a request brings, `address` where it comes from, `origin` which page made it.
//! - `sessions` are the ones that `POST /api/v1/login` gives, `remembered` the names and passwords of HTTP Basic that were right.
//! - `sign_in` checks a password, `throttle` is the waiting after wrong ones, `told` what the logs hear of it.
//! - `changes` is what follows when an account is another one: its sessions, live feeds and waiting PLC writes end.
//! - `problems` are the refusals as answers.
//!
//! While there is no account the API of a node that listens on this computer only is open for reading, to requests for a loopback
//! host name. One that listens on the network answers nobody but the first login and the open routes.

mod address;
mod changes;
mod credentials;
mod origin;
mod problems;
mod remembered;
mod sessions;
mod sign_in;
mod throttle;
mod told;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use ring::digest::{digest, SHA256};
use tokio::sync::{watch, Mutex as AsyncMutex};

use opentag_core::accounts::{Account, Accounts, Refused};
use opentag_core::config::audit::AuditLog;
use opentag_core::config::Role;

use crate::answer::Problem;

pub(crate) use address::{is_for_this_computer, Address, Client};
pub(crate) use changes::record_in;
use changes::WhenChanged;
pub(crate) use credentials::Credentials;
pub(crate) use origin::is_our_origin;
use problems::{no_accounts, session_ended, unauthorized};
use remembered::Remembered;
use sessions::Sessions;
use throttle::Throttle;
use told::Told;

/// Whom the log and the audit log name when there is no account.
const ANONYMOUS: &str = "anonymous";
/// The account of the desktop app with the engine it brings along. It is in no file.
pub const DESKTOP: &str = "desktop";
/// How often a live feed asks whether it may go on, besides being told.
const LOOK_AGAIN: Duration = Duration::from_secs(1);

const LOOPBACK_NAMES_ONLY: &str = "there is no account yet: only requests to localhost are answered";

/// The time since some moment, which only goes forward.
pub type Clock = Arc<dyn Fn() -> Duration + Send + Sync>;

type Digest = [u8; 32];

fn sha256(text: impl AsRef<[u8]>) -> Digest {
    digest(&SHA256, text.as_ref()).as_ref().try_into().expect("SHA-256 has 32 bytes")
}

/// Whom the socket of the API can be reached by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    ThisComputer,
    Network,
}

impl Reach {
    /// Of a socket that is bound to this address. All addresses (`0.0.0.0`, `::`) are the network.
    pub fn of(bound: SocketAddr) -> Self {
        if bound.ip().to_canonical().is_loopback() {
            Self::ThisComputer
        } else {
            Self::Network
        }
    }
}

/// Somebody who is let in.
#[derive(Clone)]
pub(crate) enum Who {
    Session {
        key: Digest,
        account: Account,
    },
    /// HTTP Basic with each request.
    Basic(Account),
    Desktop,
    /// Nobody has an account, and this is a read from this computer.
    Anonymous,
}

impl Who {
    pub fn account(&self) -> Option<&Account> {
        match self {
            Self::Session { account, .. } | Self::Basic(account) => Some(account),
            Self::Desktop | Self::Anonymous => None,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Session { account, .. } | Self::Basic(account) => &account.name,
            Self::Desktop => DESKTOP,
            Self::Anonymous => ANONYMOUS,
        }
    }

    pub fn role(&self) -> Role {
        match self {
            Self::Session { account, .. } | Self::Basic(account) => account.role,
            Self::Desktop => Role::Admin,
            Self::Anonymous => Role::Viewer,
        }
    }

    /// It can do nothing before it has chosen a password of its own.
    pub fn has_to_choose_a_password(&self) -> bool {
        self.account().is_some_and(|account| account.change_password)
    }
}

/// What there is to sign in to.
enum Doors {
    /// There are accounts.
    SignIn,
    /// There are none: reads from this computer are answered.
    OpenHere,
    /// There are none, and the network can reach the API.
    Closed,
    /// `users.json` cannot be read; why.
    Unreadable(String),
}

/// Who may ask what. One for a server, shared with the engine, which looks at the file of the accounts once a second
/// ([`Auth::refresh`]).
pub struct Auth {
    accounts: Arc<Accounts>,
    reach: Reach,
    /// The session of the desktop app, which does not end.
    desktop: Option<Digest>,
    sessions: Sessions,
    remembered: Remembered,
    throttle: Throttle,
    told: Told,
    /// Held while a pair of HTTP Basic is looked up and checked, so that many requests of one script at once cost one hash.
    one_basic: AsyncMutex<()>,
    /// Held while somebody gives themselves another password: for a moment their session is the one of an account that is gone.
    own_password: AsyncMutex<()>,
    /// Told when a live feed has to look whether it may go on.
    changes: watch::Sender<()>,
    when_changed: Mutex<Vec<WhenChanged>>,
}

impl Auth {
    pub fn new(accounts: Arc<Accounts>, reach: Reach) -> Self {
        let start = Instant::now();
        Self::with_clock(accounts, reach, Arc::new(move || start.elapsed()))
    }

    /// With another clock for the sessions and the waiting after wrong passwords (tests).
    pub fn with_clock(accounts: Arc<Accounts>, reach: Reach, clock: Clock) -> Self {
        Self {
            accounts,
            reach,
            desktop: None,
            sessions: Sessions::new(clock.clone()),
            remembered: Remembered::new(clock.clone()),
            throttle: Throttle::new(clock.clone()),
            told: Told::new(clock),
            one_basic: AsyncMutex::default(),
            own_password: AsyncMutex::default(),
            changes: watch::Sender::default(),
            when_changed: Mutex::default(),
        }
    }

    /// The API of the engine that the desktop app brings along: `secret` is a session of the admin [`DESKTOP`] (RFC 0005 section 9).
    /// With it the node counts as one that has accounts.
    pub fn with_desktop(mut self, secret: &str) -> Self {
        self.desktop = Some(sha256(secret));
        self
    }

    pub(crate) fn accounts(&self) -> &Accounts {
        &self.accounts
    }

    fn doors(&self) -> Doors {
        let now = self.accounts.overview();
        match now.problem {
            Some(problem) => Doors::Unreadable(problem),
            None if now.accounts > 0 || self.desktop.is_some() => Doors::SignIn,
            None if self.reach == Reach::ThisComputer => Doors::OpenHere,
            None => Doors::Closed,
        }
    }

    /// There is no account: the API only reads, for this computer.
    pub fn is_open(&self) -> bool {
        matches!(self.doors(), Doors::OpenHere)
    }

    /// Is there somebody to sign in as? Also when nobody knows, because the file cannot be read.
    pub(crate) fn has_accounts(&self) -> bool {
        matches!(self.doors(), Doors::SignIn | Doors::Unreadable(_))
    }

    /// May the web UI make the first account, if it is on this computer?
    pub(crate) fn offers_first_login(&self) -> bool {
        self.desktop.is_none() && self.accounts.offers_first_login()
    }

    /// Why the API changes nothing while there is no account.
    pub(crate) fn open_read_only(&self) -> String {
        self.no_account_yet("the API is read-only")
    }

    fn locked(&self) -> Problem {
        no_accounts(&self.no_account_yet("nothing is answered over the network"))
    }

    /// What follows from that, and how to make the first one. The web UI is named only where it can do that, as far as is known.
    fn no_account_yet(&self, so: &str) -> String {
        let how = if self.accounts.can_make_the_first_login() {
            "in the web UI on the computer of the engine, or there with"
        } else {
            "on the computer of the engine with"
        };
        format!(
            "there is no account yet, so {so}: make the first one {how} `opentag-engine user add <name> --role admin`"
        )
    }

    /// 503 when nobody can sign in because `users.json` cannot be read, 403 when there is nobody yet.
    pub(crate) fn can_sign_in(&self) -> Result<(), Problem> {
        match self.doors() {
            Doors::SignIn => Ok(()),
            Doors::Unreadable(problem) => Err(Refused::Unreadable(problem).into()),
            Doors::OpenHere | Doors::Closed => Err(self.locked()),
        }
    }

    /// Who asks with these credentials. Whether they may do what they ask for is for the guard to say; only for somebody without an
    /// account it is decided here, by `is_open_read`: the request is a read that is for everybody.
    pub(crate) async fn who_asks(
        self: &Arc<Self>,
        credentials: Credentials,
        headers: &HeaderMap,
        is_open_read: bool,
        client: &Client,
        audit: &Arc<AuditLog>,
    ) -> Result<Who, Problem> {
        if let (Some(desktop), Credentials::Session(secret)) = (&self.desktop, &credentials) {
            if sha256(secret) == *desktop {
                return Ok(Who::Desktop);
            }
        }
        match self.doors() {
            Doors::SignIn => {}
            Doors::Unreadable(problem) => return Err(Refused::Unreadable(problem).into()),
            Doors::Closed => return Err(self.locked()),
            Doors::OpenHere if !is_for_this_computer(headers) => return Err(no_accounts(LOOPBACK_NAMES_ONLY)),
            Doors::OpenHere if !is_open_read => return Err(no_accounts(&self.open_read_only())),
            Doors::OpenHere => return Ok(Who::Anonymous),
        }
        match credentials {
            Credentials::Session(secret) => {
                let key = sha256(secret);
                let account = self.account_of(&key).await;
                account.map(|account| Who::Session { key, account }).ok_or_else(session_ended)
            }
            Credentials::Basic { name, password } => self.basic(name, password, client, audit).await.map(Who::Basic),
            Credentials::Token => {
                let text = "the API tokens are gone: sign in with a user name and a password, by HTTP Basic or POST /api/v1/login. \
                            The token of before is the password of the account that was made of it";
                Err(unauthorized("tokens_are_gone", text))
            }
            Credentials::Nothing => Err(unauthorized("sign_in", "sign in with a user name and a password")),
        }
    }

    /// The account of a session that has not ended, as it is in force.
    async fn account_of(&self, key: &Digest) -> Option<Account> {
        let now = self.accounts.current(&self.sessions.account(key)?);
        if now.is_some() {
            return now;
        }
        // it may be the session that gives its account another password at this moment
        let _done = self.own_password.lock().await;
        self.accounts.current(&self.sessions.account(key)?)
    }

    /// Is this still so? The answer is who asks as they are now: 401 when the session, the account or its role is not what it was.
    pub(crate) async fn still(&self, who: Who) -> Result<Who, Problem> {
        match who {
            Who::Session { key, .. } => {
                let account = self.account_of(&key).await;
                account.map(|account| Who::Session { key, account }).ok_or_else(session_ended)
            }
            Who::Basic(account) => self.accounts.current(&account).map(Who::Basic).ok_or_else(session_ended),
            Who::Anonymous if !self.is_open() => Err(unauthorized("sign_in", "there are accounts by now: sign in")),
            who => Ok(who),
        }
    }

    /// Waits until somebody who is let in is so no more. As long as it is waited for, their session is in use.
    pub(crate) async fn until_ended(&self, who: Who) {
        let mut changes = self.changes.subscribe();
        while self.still(who.clone()).await.is_ok() {
            let _ = tokio::time::timeout(LOOK_AGAIN, changes.changed()).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use opentag_core::accounts::{Cost, Place};
    use opentag_core::config::ManageUsers;

    use super::testing::{address, folder, Time};
    use super::*;

    /// An open page needs no other request to stay signed in.
    #[tokio::test(start_paused = true)]
    async fn a_live_feed_keeps_its_session_in_use_for_30_days() {
        const HOUR: Duration = Duration::from_secs(3600);
        let (dir, time) = (folder(), Time::default());
        let accounts = Accounts::open(Place::new(&dir, None), ManageUsers::Api, Cost::FOR_TESTS);
        let made = accounts.first_login("anna", "a long password", "ui", &|_, _| Ok(())).unwrap().account.unwrap();
        let auth = Arc::new(Auth::with_clock(Arc::new(accounts), Reach::ThisComputer, time.clock()));
        let (client, audit) = (Client { address: address("127.0.0.1"), via: "ui" }, AuditLog::new(None));
        let mut asked = Vec::new();
        for _ in 0..2 {
            let session = Credentials::Session(auth.sign_in_first(&made, &client, &audit).unwrap());
            asked.push(auth.who_asks(session, &HeaderMap::new(), true, &client, &Arc::new(AuditLog::new(None))).await);
        }
        let [of_the_feed, idle] = asked.try_into().ok().unwrap();
        let (of_the_feed, idle) = (of_the_feed.ok().unwrap(), idle.ok().unwrap());
        let feed = tokio::spawn({
            let (auth, who) = (auth.clone(), of_the_feed.clone());
            async move { auth.until_ended(who).await }
        });
        for _ in 0..30 * 24 / 6 - 1 {
            time.pass(6 * HOUR);
            tokio::time::sleep(2 * LOOK_AGAIN).await;
        }
        assert!(auth.still(of_the_feed).await.is_ok() && !feed.is_finished());
        assert!(auth.still(idle).await.is_err(), "the one without a feed is over since long");
        time.pass(6 * HOUR);
        feed.await.unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn everything_but_a_loopback_address_is_the_network() {
        for (bound, reach) in [
            ("127.0.0.1:8080", Reach::ThisComputer),
            ("127.0.0.2:8080", Reach::ThisComputer),
            ("[::1]:8080", Reach::ThisComputer),
            ("0.0.0.0:8080", Reach::Network),
            ("[::]:8080", Reach::Network),
            ("192.0.2.1:8080", Reach::Network),
        ] {
            assert_eq!(Reach::of(bound.parse().unwrap()), reach, "{bound}");
        }
    }
}

/// What the tests of this folder share.
#[cfg(test)]
mod testing {
    use std::net::IpAddr;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use opentag_core::accounts::{Cost, Place};
    use opentag_core::config::ManageUsers;
    use opentag_core::sync::lock;

    use super::*;

    /// A clock that stands still until it is told.
    #[derive(Clone)]
    pub struct Time(Arc<Mutex<Duration>>);

    impl Default for Time {
        /// Not zero, so that a time before the start is none that can be told from it.
        fn default() -> Self {
            Self(Arc::new(Mutex::new(Duration::from_secs(1000))))
        }
    }

    impl Time {
        pub fn clock(&self) -> Clock {
            let time = self.0.clone();
            Arc::new(move || *lock(&time))
        }

        pub fn pass(&self, time: Duration) {
            *lock(&self.0) += time;
        }
    }

    pub fn folder() -> PathBuf {
        static MADE: AtomicUsize = AtomicUsize::new(0);
        let name = format!("opentag-api-auth-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub fn address(ip: &str) -> Address {
        Address::of_ip(Some(ip.parse::<IpAddr>().unwrap()))
    }

    /// An account of its own each time: also one of the same name has another password.
    pub fn account(name: &str) -> Account {
        let dir = folder();
        let accounts = Accounts::open(Place::new(&dir, None), ManageUsers::Api, Cost::FOR_TESTS);
        let made = accounts.first_login(name, "a long password", "ui", &|_, _| Ok(()));
        std::fs::remove_dir_all(&dir).unwrap();
        made.unwrap().account.unwrap()
    }
}
