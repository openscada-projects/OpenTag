"use strict";
// Does MQTT keep up with the polling when other programs take the CPU? (D-826)
//
//   node tests/stress/mqtt_short_cpu.js <opentag-engine> [--cpus 0] [--busy 6] [--secs 25] [--devices 2000] [--tags 100]
//
// 2,000 simulator devices of 100 tags at 1 s and 20 of 200 tags at 100 ms, published once a second to a Mosquitto. When the engine has
// started, it, the broker and `--busy` endless loops share the CPUs `--cpus`. One line of JSON is printed: what was polled, what
// the broker took, and the outbox every 2.5 s. Needs Linux (`taskset`), Node 18 and `mosquitto`; everything is on 127.0.0.1.

const fs = require("fs");
const net = require("net");
const os = require("os");
const path = require("path");
const { spawn, execFileSync } = require("child_process");

const args = process.argv.slice(2);
const option = (name, otherwise) => {
  const at = args.indexOf(`--${name}`);
  return at < 0 ? otherwise : args[at + 1];
};
if (!args[0] || args[0].startsWith("--")) {
  console.error("usage: node tests/stress/mqtt_short_cpu.js <opentag-engine> [--cpus 0] [--busy 6] [--secs 25]");
  process.exit(2);
}
const ENGINE = path.resolve(args[0]);
const CPUS = option("cpus", "0");
const BUSY = Number(option("busy", 6));
const SECS = Number(option("secs", 25));
const DEVICES = Number(option("devices", 2000));
const TAGS = Number(option("tags", 100));
const FAST = 20;

const work = fs.mkdtempSync(path.join(os.tmpdir(), "opentag-short-cpu-"));
const children = [];
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

function start(command, commandArgs, name) {
  const log = fs.openSync(path.join(work, `${name}.log`), "w");
  const child = spawn(command, commandArgs, { stdio: ["ignore", log, log] });
  children.push(child);
  return child;
}

process.on("exit", () => {
  for (const child of children) child.kill("SIGKILL");
  fs.rmSync(work, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
});

function freePort() {
  return new Promise((done) => {
    const server = net.createServer();
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => done(port));
    });
  });
}

function device(channel, name, scan, tags) {
  return {
    id: `${channel}/${name}`, channel, name, driver: "simulator", host: "sim", port: 0, scan_ms: scan, min_scan_ms: 100,
    timeout_ms: 5000, retries: 1, publish: { sub_device_id: name, mode: "interval", interval_ms: 1000 }, tags,
  };
}

function project() {
  const plant = Array.from({ length: DEVICES }, (_, i) =>
    device("Plant", `D${String(i).padStart(4, "0")}`, 1000, Array.from({ length: TAGS }, (_, t) => ({
      name: `T${t}`, address: t % 2 ? "RAMP(30000, 0, 100)" : `SINE(${20000 + (i % 40) * 1000}, 20, 95)`, dtype: "float32",
    }))));
  const fast = Array.from({ length: FAST }, (_, i) =>
    device("Fast", `F${String(i).padStart(3, "0")}`, 100, Array.from({ length: 200 }, (_, t) => ({
      name: `V${t}`, address: t % 3 === 0 ? "RANDOM(0, 100)" : `SINE(${5000 + t * 37}, 0, 100)`, dtype: "float64",
    }))));
  return { version: 2, revision: 1, name: "load", channels: [{ name: "Plant", devices: plant }, { name: "Fast", devices: fast }] };
}

async function metrics(port) {
  const text = await (await fetch(`http://127.0.0.1:${port}/metrics`)).text();
  return (name, label = "") => text.split("\n")
    .filter((line) => (line.startsWith(`${name}{`) || line.startsWith(`${name} `)) && line.includes(label))
    .reduce((sum, line) => sum + Number(line.slice(line.lastIndexOf(" ") + 1)), 0);
}

// Seconds of CPU that the threads of `pid` have used, by name without its number.
function threads(pid) {
  const used = {};
  for (const id of fs.readdirSync(`/proc/${pid}/task`)) {
    let stat;
    try {
      stat = fs.readFileSync(`/proc/${pid}/task/${id}/stat`, "utf8");
    } catch {
      continue; // it has ended
    }
    const name = stat.slice(stat.indexOf("(") + 1, stat.lastIndexOf(")")).replace(/[-_]?\d+$/, "");
    const fields = stat.slice(stat.lastIndexOf(")") + 2).split(" ");
    used[name] = (used[name] || 0) + (Number(fields[11]) + Number(fields[12])) / 100;
  }
  return used;
}

async function main() {
  const [mqtt, api] = [await freePort(), await freePort()];
  const config = path.join(work, "config");
  fs.mkdirSync(config);
  fs.writeFileSync(path.join(config, "project.json"), JSON.stringify(project()));
  fs.writeFileSync(path.join(config, "node.yaml"), [
    "instance: load", "log_level: WARNING", `mqtt: {host: 127.0.0.1, port: ${mqtt}, client_id: load}`,
    `saf: {path: ${work}/saf.sqlite}`, `api: {bind: 127.0.0.1, port: ${api}, audit_log: ${work}/audit.jsonl}`, "",
  ].join("\n"));
  fs.writeFileSync(path.join(work, "mosquitto.conf"),
    `listener ${mqtt} 127.0.0.1\nallow_anonymous true\npersistence false\nmax_queued_messages 0\n`);
  start("taskset", ["-c", CPUS, "mosquitto", "-c", path.join(work, "mosquitto.conf")], "mosquitto");
  await sleep(300);
  const engine = start(ENGINE, ["run", "--config", config], "engine");
  const begun = Date.now();
  for (;;) {
    const ready = await metrics(api).then((m) => m("mqtt_published_total") > 2 * DEVICES, () => false);
    if (ready) break;
    if (engine.exitCode !== null || Date.now() - begun > 60000) {
      throw new Error(`the engine did not start:\n${fs.readFileSync(path.join(work, "engine.log"), "utf8").slice(0, 2000)}`);
    }
    await sleep(250);
  }
  execFileSync("taskset", ["-a", "-p", "-c", CPUS, String(engine.pid)], { stdio: "ignore" });
  for (let i = 0; i < BUSY; i++) start("taskset", ["-c", CPUS, "sh", "-c", "while :; do :; done"], `busy${i}`);
  await sleep(3000);

  const [first, cpu, from] = [await metrics(api), threads(engine.pid), Date.now()];
  const outbox = [first("north_backlog_messages", 'agent="mqtt"')];
  let last = first;
  while (Date.now() - from < SECS * 1000) {
    await sleep(2500);
    last = await metrics(api);
    outbox.push(last("north_backlog_messages", 'agent="mqtt"'));
  }
  const secs = (Date.now() - from) / 1000;
  const grew = (name) => last(name) - first(name);
  console.log(JSON.stringify({
    cpus: CPUS, busy: BUSY, secs: Number(secs.toFixed(1)),
    polls_per_s: Math.round(grew("poll_cycle_seconds_count") / secs), polls_wanted: DEVICES + 10 * FAST,
    late_polls: grew("poll_overrun_total"),
    delivered_per_s: Math.round(grew("mqtt_published_total") / secs), messages_wanted: DEVICES + FAST,
    outbox,
    ack_ms: Number(((1000 * grew("mqtt_ack_seconds_sum")) / Math.max(1, grew("mqtt_ack_seconds_count"))).toFixed(1)),
    engine_cpus: Object.fromEntries(Object.entries(threads(engine.pid))
      .map(([name, used]) => [name, Number(((used - (cpu[name] || 0)) / secs).toFixed(3))]).filter(([, used]) => used > 0.005)),
  }));
}

main().then(() => process.exit(0), (why) => {
  console.error(why.message);
  process.exit(1);
});
