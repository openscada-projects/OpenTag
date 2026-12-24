//! A write that waits for the wire of a channel (D-753), with everything real but the PLCs: the engine, its Modbus TCP and RTU
//! drivers and the write pipeline, over slaves on loopback that answer when the test lets them.

use std::future::Future;
use std::sync::atomic::AtomicI64;
use std::sync::mpsc;
use std::sync::Mutex as StdMutex;

use opentag_core::config::audit::{AuditFilter, AuditLog};
use opentag_core::value::{now_utc, Clock, Quality};
use opentag_core::writes::service::{NewRequest, People, Principal, WriteService};
use opentag_core::writes::Refusal;
use opentag_testkit::wait::eventually;
use opentag_testkit::{CountingProxy, ModbusSlave};

use super::tests::Rig;
use super::*;

const DEV: &str = "Plant/PLC1";

/// The two devices of the channel, the one that is written and the one whose answers hold the wire, and a device of another
/// channel.
#[derive(Clone)]
struct Project {
    port: u16,
    scan_ms: u64,
    max: i64,
    neighbour: u16,
    neighbour_scan_ms: u64,
    other: u16,
    other_scan_ms: u64,
    timeout_ms: u64,
    /// The written device and the one of the other channel are units 1 and 2 of one serial line (Modbus RTU).
    one_line: bool,
}

impl Project {
    fn json(&self) -> Value {
        let device = |channel: &str, name: &str, port: u16, scan_ms: u64, tags: Value| {
            json!({"name": channel, "devices": [{"id": format!("{channel}/{name}"), "channel": channel, "name": name,
                "driver": "modbus_tcp", "host": "127.0.0.1", "port": port, "scan_ms": scan_ms, "min_scan_ms": 100,
                "timeout_ms": 30000, "retries": 0, "publish": {"sub_device_id": name}, "tags": tags}]})
        };
        let grant = json!({"roles": ["operator"], "interfaces": ["rest"], "confirm": "none", "min": 0, "max": self.max,
                           "interlocks": ["REMOTE == 1"]});
        let mut plant = device(
            "Plant",
            "PLC1",
            self.port,
            self.scan_ms,
            json!([{"name": "SP", "address": "400001", "dtype": "uint16", "write": grant},
                   {"name": "REMOTE", "address": "400002", "dtype": "uint16"}]),
        );
        plant["devices"][0]["writes"] = json!({"enabled": true, "identity": "none"});
        let plain = json!([{"name": "T", "address": "400001", "dtype": "uint16"}]);
        let neighbour = device("Plant", "PLC2", self.neighbour, self.neighbour_scan_ms, plain.clone());
        plant["devices"].as_array_mut().unwrap().push(neighbour["devices"][0].clone());
        let mut other = device("Other", "PLC3", self.other, self.other_scan_ms, plain);
        plant["devices"][0]["timeout_ms"] = json!(self.timeout_ms);
        if self.one_line {
            for (unit, channel) in [(1, &mut plant), (2, &mut other)] {
                channel["devices"][0]["driver"] = json!("modbus_rtu");
                channel["devices"][0]["params"] = json!({"transport": "tcp", "unit_id": unit});
            }
        }
        json!({"version": 2, "revision": 1, "name": "last-look", "channels": [plant, other]})
    }
}

/// An engine whose write to `SP` waits: its checks have passed, and a request of somebody else is on the wire.
struct Waiting {
    rig: Rig,
    writes: Arc<WriteService>,
    /// By how many seconds the clock of the write pipeline is ahead.
    ahead: Arc<AtomicI64>,
    project: Project,
    plc: ModbusSlave,
    /// Counts what the engine sends to the device.
    wire: CountingProxy,
    neighbour: ModbusSlave,
    _other: ModbusSlave,
    asked: JoinHandle<Result<Value, Refusal>>,
}

/// Who holds the wire up.
#[derive(Clone, Copy, PartialEq)]
enum Busy {
    /// A poll of the device itself, which has its state as well.
    Device,
    /// A poll of another device of the channel.
    Neighbour,
    /// Not the wire of the channel but the serial line that its driver shares with another channel.
    Line,
}

impl Waiting {
    async fn start(name: &str, busy: Busy) -> Self {
        Self::start_with(name, busy, 30_000).await
    }

    /// `timeout_ms`: of the device that is written.
    async fn start_with(name: &str, busy: Busy, timeout_ms: u64) -> Self {
        let one_line = busy == Busy::Line;
        let plc = if one_line { ModbusSlave::start_rtu(&[1, 2]).await } else { ModbusSlave::start().await }.unwrap();
        let (neighbour, other) = (ModbusSlave::start().await.unwrap(), ModbusSlave::start().await.unwrap());
        plc.set_holding(0, 100);
        plc.set_holding(1, 1); // REMOTE
        let at = plc.addr();
        let wire = if one_line { CountingProxy::start_rtu(at).await } else { CountingProxy::start(at).await }.unwrap();
        let project = Project {
            port: wire.addr().port(),
            // a poll of the device has to come soon, or none at all
            scan_ms: if busy == Busy::Device { 1000 } else { 10_000 },
            max: 1000,
            neighbour: neighbour.addr().port(),
            neighbour_scan_ms: if one_line { 10_000 } else { 100 },
            other: if one_line { wire.addr().port() } else { other.addr().port() },
            other_scan_ms: if one_line { 100 } else { 500 },
            timeout_ms,
            one_line,
        };
        let node = |_: &str| "writes: {enabled: true, interfaces: [rest]}\n".to_string();
        let rig = Rig::start(name, &project.json(), node).await;
        let poller = rig.poller.clone();

        // the accounts are looked at after the checks and before the line `write.sending`: there the test takes the wire
        let ((passed, checks), (go, taken)) = (mpsc::channel(), mpsc::channel::<()>());
        let taken = StdMutex::new(Some(taken));
        let past_the_gate = Arc::new(AtomicBool::new(false));
        let people: People = Arc::new({
            let past_the_gate = past_the_gate.clone();
            move |_| {
                if let Some(taken) = taken.lock().unwrap().take() {
                    // the tasks of this thread go on elsewhere
                    tokio::task::block_in_place(|| {
                        passed.send(()).unwrap();
                        taken.recv().unwrap();
                    });
                    past_the_gate.store(true, SeqCst);
                }
                true
            }
        });
        let audit = Arc::new(AuditLog::new(Some(rig.dir().join("audit.jsonl"))));
        let kill_file = rig.dir().join("config/writes.disabled");
        let ahead = Arc::new(AtomicI64::new(0));
        let clock: Clock = Arc::new({
            let ahead = ahead.clone();
            move || now_utc() + chrono::Duration::seconds(ahead.load(SeqCst))
        });
        let node = poller.writes_cfg();
        let writes = WriteService::new(poller.clone(), people, audit.clone(), node, kill_file, Some(clock));
        poller.set_write_service(writes.clone());

        eventually("the devices are polled", 30, || {
            let good = |tag: &str| poller.store.get(DEV, tag).is_some_and(|v| v.quality == Quality::Good);
            good("SP") && good("REMOTE") && !neighbour.requests().is_empty()
        })
        .await;
        let waits = Arc::new(AtomicBool::new(false));
        let asked = tokio::spawn({
            let (writes, waits) = (writes.clone(), waits.clone());
            let who =
                Principal { name: "olga".into(), person: 1, role: "operator".into(), client: "192.0.2.50".into() };
            let (device, tag, value) = (DEV.into(), "SP".into(), json!(500));
            let request = NewRequest { device, tag, value, idempotency_key: "one".into(), client_time: now_utc() };
            async move {
                let mut write = std::pin::pin!(writes.request(&who, request));
                // from there the write goes on without a break until it has to wait for the device or its wire
                std::future::poll_fn(|cx| {
                    let answer = write.as_mut().poll(cx);
                    waits.fetch_or(answer.is_pending() && past_the_gate.load(SeqCst), SeqCst);
                    answer
                })
                .await
            }
        });
        let mut there = false;
        eventually("the checks have passed", 30, || {
            there = checks.try_recv().is_ok();
            there || asked.is_finished()
        })
        .await;
        assert!(there, "the write did not get as far as the wire: {:?}", asked.await.unwrap());
        let slave = if busy == Busy::Neighbour { &neighbour } else { &plc };
        slave.hold();
        eventually("another request holds the wire", 30, || slave.waiting() > 0).await;
        go.send(()).unwrap();
        eventually("the write waits for the wire", 30, || waits.load(SeqCst)).await;
        let sending = AuditFilter { action: Some("write.sending".into()), ..Default::default() };
        assert_eq!(audit.tail(9, 0, &sending).len(), 1);
        Self { rig, writes, ahead, project, plc, wire, neighbour, _other: other, asked }
    }

    /// Let the wire go. The answer of the write, and how many frames that write something reached the device.
    async fn go(self) -> (Result<Value, Refusal>, usize) {
        self.plc.release();
        self.neighbour.release();
        let answer = self.asked.await.unwrap();
        self.rig.finish().await;
        (answer, self.wire.non_read_frames().len())
    }

    async fn reload(&self, project: &Project) {
        self.rig.write_project(&project.json());
        self.rig.poller.reload().await.expect("reload");
    }
}

/// The write was not sent, for this reason.
#[track_caller]
fn refused((answer, frames): (Result<Value, Refusal>, usize), reason: &str, text: &str) {
    assert_eq!(frames, 0, "{reason}: {answer:?}");
    let refusal = answer.unwrap_err();
    assert_eq!(refusal.code.as_str(), reason, "{refusal}");
    assert!(refusal.message.starts_with("nothing was sent: ") && refusal.message.contains(text), "{refusal}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_that_waited_for_the_wire_goes_out_once_when_nothing_changed() {
    for busy in [Busy::Device, Busy::Neighbour, Busy::Line] {
        let w = Waiting::start("look-same", busy).await;
        let (answer, frames) = w.go().await;
        assert_eq!(answer.unwrap()["state"], "written");
        assert_eq!(frames, 1);
    }
    // a reload of another channel is nothing to this one
    let w = Waiting::start("look-other", Busy::Neighbour).await;
    w.reload(&Project { other_scan_ms: 700, ..w.project.clone() }).await;
    let (answer, frames) = w.go().await;
    assert_eq!(answer.unwrap()["state"], "written");
    assert_eq!(frames, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_is_not_sent_when_the_kill_switch_is_thrown_while_it_waits() {
    for busy in [Busy::Neighbour, Busy::Line] {
        let w = Waiting::start("look-kill", busy).await;
        let who = Principal { name: "ada".into(), person: 2, role: "admin".into(), client: "192.0.2.51".into() };
        assert_eq!(w.writes.kill(&who, "test").unwrap()["kill_switch"], true);
        refused(w.go().await, "write.killswitch", "the kill switch is on");
    }
}

/// The write had to wait for longer than an answer may take. No frame has gone out by then, so it is not `unknown`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_whose_serial_line_stays_busy_was_not_sent() {
    let w = Waiting::start_with("look-line", Busy::Line, 400).await;
    let answer = w.asked.await.unwrap();
    refused((answer, w.wire.non_read_frames().len()), "write.not_sent", "busy for 0.6 s");
    w.plc.release();
    w.rig.finish().await;
    assert!(w.wire.non_read_frames().is_empty(), "nor does it go out later");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_is_not_sent_when_a_reload_turns_writes_off_while_it_waits() {
    let w = Waiting::start("look-off", Busy::Neighbour).await;
    let node = w.rig.dir().join("config/node.yaml");
    let text = std::fs::read_to_string(&node).unwrap();
    std::fs::write(&node, text.replace("writes: {enabled: true", "writes: {enabled: false")).unwrap();
    w.reload(&w.project).await;
    refused(w.go().await, "write.node_disabled", "writes are not enabled on this node");
}

/// The device is polled between the checks and the frame when one of its polls is on the wire first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_is_not_sent_when_the_poll_it_waited_for_says_that_its_interlock_is_false() {
    let w = Waiting::start("look-interlock", Busy::Device).await;
    w.plc.set_holding(1, 0);
    refused(w.go().await, "write.interlock", "REMOTE");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_is_not_sent_when_the_value_became_too_old_while_it_waited() {
    let w = Waiting::start("look-stale", Busy::Neighbour).await;
    w.ahead.store(21, SeqCst);
    refused(w.go().await, "write.stale", "SP has no good value from the last 20.0 s");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_is_not_sent_when_the_node_became_the_standby_while_it_waited() {
    let w = Waiting::start("look-standby", Busy::Neighbour).await;
    w.rig.poller.set_active(false).await;
    refused(w.go().await, "write.standby", "not the active node");
}

/// The lease of the pair can run out while the role is still the active one (RFC 0003 section 10).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_is_not_sent_when_the_lease_of_the_pair_ran_out_while_it_waited() {
    for busy in [Busy::Neighbour, Busy::Line] {
        let w = Waiting::start("look-fence", busy).await;
        w.rig.poller.fence.store(0, SeqCst);
        refused(w.go().await, "write.standby", "lease");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_is_not_sent_when_a_reload_changed_its_device_or_its_grant_while_it_waited() {
    // another PLC: neither the old one nor the new one gets the frame
    let w = Waiting::start("look-host", Busy::Neighbour).await;
    let elsewhere = ModbusSlave::start().await.unwrap();
    elsewhere.set_holding(0, 100);
    elsewhere.set_holding(1, 1);
    let there = CountingProxy::start(elsewhere.addr()).await.unwrap();
    w.reload(&Project { port: there.addr().port(), ..w.project.clone() }).await;
    refused(w.go().await, "write.state", "a reload changed");
    assert!(there.non_read_frames().is_empty());

    let w = Waiting::start("look-grant", Busy::Neighbour).await;
    w.reload(&Project { max: 400, ..w.project.clone() }).await;
    refused(w.go().await, "write.range", "400");
    let w = Waiting::start("look-grant-2", Busy::Neighbour).await;
    w.reload(&Project { max: 600, ..w.project.clone() }).await;
    refused(w.go().await, "write.state", "a reload changed");
}

/// The device is the same, and another worker has it: the old one has no say on the wire any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_is_not_sent_by_a_worker_that_a_reload_replaced() {
    let w = Waiting::start("look-worker", Busy::Neighbour).await;
    w.reload(&Project { neighbour_scan_ms: 200, ..w.project.clone() }).await;
    refused(w.go().await, "write.not_sent", "a reload started the channel again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_write_is_not_sent_when_the_engine_stops_while_it_waits() {
    let w = Waiting::start("look-stop", Busy::Neighbour).await;
    w.rig.poller.stop().await;
    refused(w.go().await, "write.not_sent", "the engine is stopping");
}
