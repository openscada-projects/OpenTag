//! `opentag-engine discover`: a search for devices from the command line, without a project and without a running engine.
//!
//! It does not know of a running engine or of a second command, so their paces add up. It leaves no entry in the audit log: a running
//! engine has the end of the chain in its memory, and an entry of another program would break it (D-755).

use std::fmt::Display;
use std::io::{stderr, stdout, Write as _};
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};
use tokio_util::sync::CancellationToken;

use opentag_core::discover::{timeout, Found, Range, Search, Sweep, MAX_ADDRESSES};

use super::{run, search_of, Answer, End, Ended, Job, Progress};

/// The exit code when Ctrl-C ended the run, as a shell has it.
const INTERRUPTED: i32 = 130;

/// After so many addresses the command says how far it is: at the pace of a run, every 15 seconds.
const TOLD_EVERY: usize = 50;

#[derive(clap::Args)]
pub struct Args {
    /// The driver to look for devices with: ab_logix or enip. Both ask the same question and find the same devices; the answer says
    /// which driver can read a device
    #[arg(long, value_name = "NAME")]
    driver: String,
    /// The addresses to ask: 192.168.1.0/24, 192.168.1.10-192.168.1.40, 192.168.1.10-40 or 192.168.1.12. Private networks only,
    /// and at most 256 addresses
    #[arg(long)]
    range: String,
    /// How long to wait for answers after each of the two rounds, 500 to 5000; 2500 when it is left out
    #[arg(long, value_name = "MS")]
    timeout_ms: Option<u64>,
    /// Print JSON instead of a table
    #[arg(long)]
    json: bool,
}

/// `opentag-engine discover`: the devices go to the standard output, everything else to the standard error. Returns the exit code: 0
/// when the run came to its end, also when nobody answered, 2 when it could not run or its result could not be written,
/// [`INTERRUPTED`] after Ctrl-C.
pub async fn command(args: Args) -> i32 {
    look(&args).await.unwrap_or_else(|e| {
        say(format_args!("discover: {e}"));
        2
    })
}

/// Writes a part of the result. `println!` would end the program with a panic when the disk is full or the reader has left.
fn give(text: impl Display) -> Result<(), String> {
    writeln!(stdout(), "{text}").map_err(|e| format!("cannot write the result: {e}"))
}

/// Tells how the search goes on. It goes on also when nobody can read that.
fn say(text: impl Display) {
    let _ = writeln!(stderr(), "{text}");
}

async fn look(args: &Args) -> Result<i32, String> {
    let search = search_of(&args.driver)?;
    let range = Range::parse(&args.range)?;
    let timeout = timeout(args.timeout_ms)?;
    let all = range.addresses().len();
    say(beginning(&range, search, timeout));
    if range.limit_reached() {
        say(format_args!("the range has more addresses than one run asks: only the first {MAX_ADDRESSES} are asked"));
    }

    let cancel = CancellationToken::new();
    let (mut devices, mut given) = (Vec::new(), Ok(()));
    let tell = |progress| match progress {
        Progress::Asked(n) if n % TOLD_EVERY == 0 && n < all => say(format_args!("{n} of {all} addresses asked")),
        Progress::Asked(_) => {}
        Progress::Found(answer) => {
            if !args.json {
                given = give(row(&answer, answer.is_compiled_in()));
                if given.is_err() {
                    cancel.cancel(); // nobody would see what else is found
                }
            }
            devices.push(answer);
        }
    };
    let job = Job { search, range: &range, timeout, not_before: Instant::now() };
    let (ended, _) = {
        let mut running = std::pin::pin!(run(job, || true, &cancel, tell));
        tokio::select! {
            // the first one, so that Ctrl-C is caught before the first question goes out
            biased;
            Ok(()) = tokio::signal::ctrl_c() => {
                cancel.cancel();
                running.await
            }
            ended = &mut running => ended,
        }
    };
    given?;
    if let End::Failed(why) = ended.how {
        return Err(why);
    }
    if args.json {
        let state = if ended.how == End::Done { "done" } else { "cancelled" };
        let body = json!({
            "state": state,
            "driver": args.driver,
            "range": range.to_string(),
            "addresses": all,
            "asked": ended.asked,
            "limit_reached": range.limit_reached(),
            "devices": devices.iter().map(Answer::json).collect::<Vec<_>>(),
        });
        give(format_args!("{body:#}"))?;
    }
    say(summary(&ended, all, devices.len()));
    Ok(if ended.how == End::Done { 0 } else { INTERRUPTED })
}

/// What the command says before the first question goes out.
fn beginning(range: &Range, search: &Search, timeout: Duration) -> String {
    let whom = match range.addresses() {
        [first, .., last] => format!("{}, {first} to {last},", addresses(range.addresses().len())),
        one => one.iter().map(ToString::to_string).collect(),
    };
    let port = range.port().unwrap_or(search.port);
    format!("asking {whom} over UDP {port}; this takes up to {}", in_words(Sweep::longest(range, timeout)))
}

/// What it says at the end of a run that asked `ended.asked` of `all` addresses.
fn summary(ended: &Ended, all: usize, found: usize) -> String {
    let asked = if ended.asked == all { addresses(all) } else { format!("{} of {}", ended.asked, addresses(all)) };
    let devices = if found == 1 { "device" } else { "devices" };
    let text = format!("{asked} asked, {found} {devices} found");
    match (&ended.how, &ended.not_sent) {
        (End::Done, Some(why)) if ended.asked < all => format!("{text}; not every question could be sent: {why}"),
        (End::Done, _) => text,
        _ => format!("cancelled: {text}"),
    }
}

/// One line for a device. In brackets is what somebody who adds it has to know: the parameters it needs, the one to look at, and
/// that this build does not have its driver.
fn row(answer: &Answer, compiled_in: bool) -> String {
    let Found { identity, driver, params, hint } = &answer.found;
    let text = |key: &str| identity.get(key).and_then(Json::as_str).unwrap_or_default();
    let serial = identity.get("serial").and_then(Json::as_u64).unwrap_or_default();
    let mut notes: Vec<String> = params.iter().map(|(name, value)| format!("{name}: {value}")).collect();
    notes.extend(hint.map(|name| format!("check {name}")));
    if !compiled_in {
        notes.push(format!("{driver} is not compiled in"));
    }
    let notes = if notes.is_empty() { String::new() } else { format!("  ({})", notes.join(", ")) };
    let (host, name, revision) = (answer.host.to_string(), text("product_name"), text("revision"));
    format!("{host:<15}  {driver:<8}  {name:<24}  {revision:<6}  serial {serial:08X}{notes}")
}

fn addresses(n: usize) -> String {
    format!("{n} {}", if n == 1 { "address" } else { "addresses" })
}

/// A time of some minutes at most, in whole seconds, rounded up.
fn in_words(time: Duration) -> String {
    match time.as_millis().div_ceil(1000) {
        s @ 0..60 => format!("{s} s"),
        s => format!("{} min {} s", s / 60, s % 60),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Map;

    use super::*;

    static NOBODY: Search = Search { port: 44818, question: b"", read: |_| None };

    fn started(range: &str, ms: u64) -> String {
        beginning(&Range::parse(range).unwrap(), &NOBODY, Duration::from_millis(ms))
    }

    #[test]
    fn it_says_first_whom_it_asks_and_how_long_that_takes_at_most() {
        assert_eq!(
            started("192.0.2.0/28", 2500),
            "asking 14 addresses, 192.0.2.1 to 192.0.2.14, over UDP 44818; this takes up to 14 s"
        );
        assert_eq!(started("127.0.0.1:45001", 500), "asking 127.0.0.1 over UDP 45001; this takes up to 2 s");
        assert_eq!(
            started("192.168.1.0/24", 2500),
            "asking 254 addresses, 192.168.1.1 to 192.168.1.254, over UDP 44818; this takes up to 2 min 38 s"
        );
        assert_eq!(in_words(Duration::from_secs(60)), "1 min 0 s");
        assert_eq!(in_words(Duration::from_millis(59_001)), "1 min 0 s");
    }

    #[test]
    fn it_says_at_the_end_how_many_were_asked_and_found() {
        let ended = |how, asked, not_sent: Option<&str>| Ended { how, asked, not_sent: not_sent.map(str::to_owned) };
        assert_eq!(summary(&ended(End::Done, 14, None), 14, 2), "14 addresses asked, 2 devices found");
        assert_eq!(summary(&ended(End::Done, 1, None), 1, 1), "1 address asked, 1 device found");
        let no_route = Some("192.0.2.14: no route");
        assert_eq!(
            summary(&ended(End::Done, 12, no_route), 14, 0),
            "12 of 14 addresses asked, 0 devices found; not every question could be sent: 192.0.2.14: no route"
        );
        // the second round has made up for it
        assert_eq!(summary(&ended(End::Done, 14, no_route), 14, 0), "14 addresses asked, 0 devices found");
        assert_eq!(
            summary(&ended(End::Cancelled, 5, None), 14, 1),
            "cancelled: 5 of 14 addresses asked, 1 device found"
        );
    }

    fn answer(name: &str, driver: &'static str) -> Answer {
        let identity = [
            ("product_name".to_owned(), json!(name)),
            ("revision".to_owned(), json!("32.11")),
            ("serial".to_owned(), json!(0x60C0_FFEEu32)),
        ];
        let found = Found { identity: Map::from_iter(identity), driver, params: Map::new(), hint: None };
        Answer { host: [192, 0, 2, 3].into(), port: 44818, found }
    }

    #[test]
    fn a_line_has_what_somebody_needs_who_adds_the_device() {
        let mut plc = answer("1769-L33ER/A LOGIX5333", "ab_logix");
        let line = "192.0.2.3        ab_logix  1769-L33ER/A LOGIX5333    32.11   serial 60C0FFEE";
        assert_eq!(row(&plc, true), line);
        plc.found.hint = Some("slot");
        assert_eq!(row(&plc, true), format!("{line}  (check slot)"));
        let mut small = answer("2080-LC50-48QWB", "ab_logix");
        small.found.params.insert("micro800".into(), json!(true));
        assert!(row(&small, true).ends_with("  serial 60C0FFEE  (micro800: true)"), "{}", row(&small, true));
    }

    #[test]
    fn a_device_whose_driver_this_build_does_not_have_is_listed_and_says_so() {
        let line = row(&answer("1766-L32BXB", "ab_pccc"), false);
        assert!(line.starts_with("192.0.2.3        ab_pccc   1766-L32BXB "), "{line}");
        assert!(line.ends_with("  serial 60C0FFEE  (ab_pccc is not compiled in)"), "{line}");
        let unknown = answer("1766-L32BXB", "a driver of nobody").json();
        assert_eq!((&unknown["driver"], &unknown["compiled_in"]), (&json!("a driver of nobody"), &json!(false)));
    }
}
