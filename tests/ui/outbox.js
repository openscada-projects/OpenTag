// Browser test of the store-and-forward controls on the Data Logger status page (plan 11, SAF-14/16), against a real
// engine with simulator devices only:
//   PW_CHANNEL=chrome NODE_PATH=<dir with playwright-core> node tests/ui/outbox.js <opentag-engine binary> [screenshot-dir]
// An outbox that cannot be opened (the node runs, the page says degraded and why), the same outbox fixed, a pause (the
// backlog grows in bytes and age, nothing is sent), a purge that asks first, a resume, a viewer who sees and cannot
// touch, and the pseudo language. Fails on any assertion, console error or Content-Security-Policy violation.
// No PLC, no broker, no database server, no real data.
"use strict";
// live_world.js reads <engine> <simulator> [shots]; this test needs no Logix simulator
process.argv.splice(3, 0, "unused");
const w = require("./live_world.js");
const { fs, os, path, check, shot, watch, waitFor, http, ADMIN, VIEWER, problems } = w;
const engine = path.resolve(process.argv[2]);

function project() {
  return {
    version: 2, revision: 1, name: "outbox-ui", title: "Outbox UI",
    channels: [{ name: "Plant A", devices: [{ id: "Plant A/PLC1", channel: "Plant A", name: "PLC1", driver: "simulator", host: "sim", port: 0,
      scan_ms: 200, min_scan_ms: 200, publish: { sub_device_id: "SIM_PLC1" },
      tags: [{ name: "LEVEL", address: "SINE(20000, 50, 40)", dtype: "float32" }, { name: "COUNT", address: "COUNTER", dtype: "int32" }] }] }],
    log_groups: [{ id: "tanks", select: { include: ["Plant A/PLC1/LEVEL", "Plant A/PLC1/COUNT"] }, trigger: { kind: "interval", every_ms: 1000 }, destination: "db", table: "plant_tanks" }],
  };
}

async function main() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "opentag-ui-outbox-"));
  fs.mkdirSync(path.join(dir, "cfg"));
  fs.writeFileSync(path.join(dir, "cfg/project.json"), JSON.stringify(project()));
  // a file where the logger's outbox directory should be: its outbox cannot be opened
  fs.writeFileSync(path.join(dir, "outbox"), "a file where the directory of an outbox should be");
  const port = await w.freePort();
  fs.writeFileSync(path.join(dir, "cfg/node.yaml"),
    `instance: ui-outbox\nmqtt: {host: 127.0.0.1, port: 1, client_id: ui-outbox}\nsaf: {path: ${dir}/saf.sqlite}\napi:\n  bind: 127.0.0.1\n  port: ${port}\n  audit_log: ${dir}/audit.jsonl\n  tokens:\n    - {name: ada, role: admin, token_env: UI_ADMIN}\n    - {name: vera, role: viewer, token_env: UI_VIEWER}\n` +
    `logger:\n  outbox_dir: '${dir}/outbox'\n  destinations:\n    db: {type: sqlite, path: '${dir}/log.sqlite'}\n`);
  w.spawnLogged(engine, ["run", "--config", path.join(dir, "cfg")], { cwd: dir, env: Object.assign({}, process.env, { UI_ADMIN: ADMIN, UI_VIEWER: VIEWER }) }, "engine");
  const base = `http://127.0.0.1:${port}`;
  const api = async (method, p, token, body) => (await http(port, method, p, token || ADMIN, body)).json;
  await waitFor(async () => (await http(port, "GET", "/health/ready")).status === 200, "the engine");
  const outbox = async () => ((await api("GET", "/api/v1/outboxes")).items || []).find((o) => o.agent === "logger-db") || {};
  await waitFor(async () => (await outbox()).memory_messages >= 2, "rows waiting in memory", 30000);

  const browser = await w.launch();
  try {
    for (const pseudo of [false, true]) {
      w.setShooting(!pseudo);
      const ctx = await w.newContext(browser, pseudo);
      const page = await ctx.newPage();
      watch(page, pseudo ? "pseudo" : "en");
      const data = pseudo ? await w.collectData(page) : new Set();
      // what the engine says, not the page: agent names and kinds, file paths, the error of the operating system
      for (const s of ["mqtt", "logger", "sparkplug", "logger-db", "mqtt-1"]) data.add(s);
      const translated = w.translator(page, data, pseudo);
      await w.login(page, base);
      await page.goto(base + "/ui/#/logger/status");
      await page.waitForSelector("#dl-outbox-table tr[data-agent=logger-db]");
      const row = (agent) => page.locator(`#dl-outbox-table tr[data-agent=${agent}]`);

      // ---- an outbox that cannot be opened: the node runs, the page says so and why
      if (!pseudo) {
        await waitFor(async () => (await row("logger-db").innerText()).includes("Degraded"), "the degraded state", 20000);
        const text = await row("logger-db").innerText();
        check(text.includes("held in memory"), "the page says the messages wait in memory");
        check((await row("mqtt").innerText()).includes("Running"), "the MQTT agent's outbox is not affected");
        check((await page.locator("#dl-outbox-error").isVisible()) === false, "no error is shown for a state");
        await shot(page, "outbox-degraded");
        // fixed: the directory is made, the next housekeeping opens the file
        fs.unlinkSync(path.join(dir, "outbox"));
        fs.mkdirSync(path.join(dir, "outbox"));
        await waitFor(async () => (await row("logger-db").innerText()).includes("Running"), "the outbox to recover", 60000);
        check(true, "and it recovers by itself when the directory is fixed");
      }
      await translated("#view-logger", "the outboxes");

      // ---- pause: the outbox keeps queueing, nothing is sent
      if (!pseudo) {
        await row("logger-db").locator("button.dl-ob-pause").click();
        await waitFor(async () => (await row("logger-db").innerText()).includes("Paused"), "the paused state");
        // the state text and the buttons come from one answer, but the check reads them one after the other: wait for the buttons too
        await waitFor(async () => (await row("logger-db").locator("button.dl-ob-resume").isVisible()) && !(await row("logger-db").locator("button.dl-ob-pause").isVisible()), "the pause button to turn into resume", 15000);
        check(true, "pause turns into resume");
        await waitFor(async () => Number((await row("logger-db").locator("td.num").nth(0).innerText())) >= 4, "a backlog while paused", 30000);
        check((await row("logger-db").locator("td.num").nth(1).innerText()).includes("B"), "the backlog is shown in bytes");
        check((await row("logger-db").locator("td.num").nth(2).innerText()).includes("s"), "and its oldest age");
        await shot(page, "outbox-paused");

        // ---- purge asks first, and says how many
        await row("logger-db").locator("button.dl-ob-purge").click();
        await page.waitForSelector("#dl-outbox-table .dl-ask:visible");
        check((await row("logger-db").locator(".dl-ask").innerText()).includes("waiting messages"), "a purge asks before it deletes");
        await shot(page, "outbox-purge");
        await row("logger-db").locator("button.dl-ob-cancel").click();
        check(Number((await row("logger-db").locator("td.num").nth(0).innerText())) >= 4, "cancel deletes nothing");
        // the count the page saw goes with the request: the queue grows while paused, so a stale count is refused with a message
        await row("logger-db").locator("button.dl-ob-purge").click();
        await page.waitForSelector("#dl-outbox-table .dl-ask:visible");
        let purged = false;
        // the queue grows while paused (once a second here), so a round trip slower than that is refused: a loaded machine needs many tries
        for (let i = 0; i < 60 && !purged; i++) {
          await row("logger-db").locator("button.dl-ob-confirm").click();
          await waitFor(async () => (await row("logger-db").locator(".dl-ask").isVisible()) === false, "the purge to answer");
          if ((await page.locator("#dl-outbox-error").isVisible()) === false) purged = true;
          else {
            check((await page.locator("#dl-outbox-error").innerText()).includes("changed while you looked"), "a queue that grew since is not deleted unseen");
            await row("logger-db").locator("button.dl-ob-purge").click();
            await page.waitForSelector("#dl-outbox-table .dl-ask:visible");
          }
        }
        check(purged, "a purge of the count that was seen goes through");
        const audit = fs.readFileSync(path.join(dir, "audit.jsonl"), "utf8");
        check(audit.includes("outbox.pause") && audit.includes("outbox.purge"), "pause and purge are in the audit log");

        // ---- resume
        await row("logger-db").locator("button.dl-ob-resume").click();
        await waitFor(async () => (await row("logger-db").innerText()).includes("Running"), "the resumed state");
        await waitFor(async () => ((await api("GET", "/api/v1/logger/status")).destinations[0] || {}).written_rows > 0, "rows written again", 30000);
        await shot(page, "outbox-running");
      }
      await ctx.close();

      // ---- a viewer sees the state and is offered no controls
      if (!pseudo) {
        const vctx = await w.newContext(browser, false);
        const v = await vctx.newPage();
        watch(v, "viewer");
        await v.goto(base + "/ui/");
        await v.waitForSelector("#view-login");
        await v.fill("#view-login input[name=token]", VIEWER);
        await v.click("#view-login button[type=submit]");
        await waitFor(async () => !v.url().includes("login"), "the viewer's login", 15000);
        await v.goto(base + "/ui/#/logger/status");
        await v.waitForSelector("#dl-outbox-table tr[data-agent=logger-db]");
        check((await v.locator("#dl-outbox-table button:visible").count()) === 0, "a viewer has no pause, resume or purge button");
        await vctx.close();
      }
    }
    check(problems.length === 0, "no console errors, page errors or CSP violations: " + problems.join("; "));
  } finally {
    await browser.close();
  }
}

main().then(() => w.cleanup(0)).catch((e) => { console.error(e); w.dump(); console.error(problems.join("\n")); w.cleanup(1); });
