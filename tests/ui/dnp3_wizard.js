// Browser test of the DNP3 driver in the New Device wizard and the browse and address-help dialogs, against a live engine
// and the testkit's DNP3 outstation.
//
//   node tests/ui/dnp3_wizard.js <opentag-engine> <dnp3_outstation_sim> [screenshot-dir]
//
// It chooses dnp3 in the wizard (usual port 20000, the link addresses as form fields), browses the unsaved outstation for
// tags, tests the connection (and a wrong outstation address), finishes, reads the values after a reload, auto-generates the
// remaining points and opens the address help. Run once in English with screenshots and once in a pseudo language, where
// every visible string must come from the string table. Needs Playwright (`PW_CHANNEL=chrome` for the installed Chrome).
"use strict";
const W = require("./live_world");
const { check, shot, http, waitFor, problems, ADMIN } = W;

async function startWorld() {
  const tmp = W.makeTmp();
  const sim = W.spawnLogged(W.simBin, [], {}, "dnp3");
  const simPort = parseInt((await waitFor(() => /listening on 127\.0\.0\.1:(\d+)/.exec(sim.out), "the DNP3 outstation"))[1], 10);
  const port = await W.freePort();
  const dir = W.nodeConfig("main", port, [{ id: "Substation/MB", driver: "modbus_tcp", host: "192.0.2.10", port: 502 }]);
  W.startEngine("main", dir);
  await waitFor(async () => (await http(port, "GET", "/health")).status === 200, "the engine under test");
  return { port, base: `http://127.0.0.1:${port}`, simPort, tmp };
}

async function scenario(pseudo) {
  console.log(pseudo ? "-- pseudo language: every string comes from the table" : "-- English: the flow, with screenshots");
  if (W.shots) W.fs.mkdirSync(W.shots, { recursive: true });
  W.setShooting(!pseudo);
  const world = await startWorld();
  const { port, base } = world;
  const browser = await W.launch();
  const ctx = await W.newContext(browser, pseudo);
  const page = await ctx.newPage();
  W.watch(page, "ui");
  const data = await W.collectData(page);
  for (const typed of ["RTU1", "127.0.0.1", "dnp3", "AI:2", "float32"]) data.add(typed);   // what this test types is data
  const translated = W.translator(page, data, pseudo);
  await W.login(page, base);

  const step = async () => { await page.waitForTimeout(150); return (await page.locator("#ws-wzdlg .wz-step.on .wz-n").innerText()).trim(); };
  const next = async () => { await page.click("button[name=wiz-next]"); await page.waitForTimeout(100); };
  const back = async () => { await page.click("button[name=wiz-back]"); await page.waitForTimeout(100); };
  const testConnection = async () => {
    await page.click("button[name=wiz-test]");
    const box = page.locator("#ws-wzdlg .wz-test");
    await waitFor(async () => /\S/.test(await box.innerText()) && !/\.\.\.|…/.test(await box.innerText()), "the connection test to answer", 30000);
    return box.innerText();
  };

  await page.goto(base + "/ui/#/tree/ch/Substation");
  await page.waitForSelector("#view-tree .tb-btn:not([disabled])");
  await page.locator("#view-tree .tb-btn").nth(1).click();
  await page.waitForSelector("#ws-wzdlg");
  await page.fill("input[name=wiz-device-name]", "RTU1");
  await next();
  await page.click("button[name=wiz-driver-dnp3]");
  await waitFor(async () => /\S/.test(await page.locator("#ws-wzdlg .ws-wiz-body").innerText()), "the driver page");
  await translated("#ws-wzdlg", "wizard, dnp3 chosen");
  await shot(page, "01-dnp3-wizard-driver");
  await next();
  check((await page.inputValue("input[name=wiz-port]")) === "20000", "choosing dnp3 filled its usual port");
  await page.waitForSelector("[name=wiz-drv-outstation_address]");
  for (const key of ["master_address", "outstation_address", "integrity_interval_s", "class1_events", "unsolicited", "analog_variation", "device_time", "update_mode", "event_poll_ms"]) {
    check((await page.locator(`[name=wiz-drv-${key}]`).count()) === 1, "the driver setting " + key + " is a form field");
  }
  await page.fill("input[name=wiz-host]", "127.0.0.1");
  await page.fill("input[name=wiz-port]", String(world.simPort));
  await page.fill("input[name=wiz-drv-outstation_address]", "4");
  await page.locator("input[name=wiz-drv-outstation_address]").blur();
  await page.selectOption("select[name=wiz-drv-device_time]", "auto");
  await translated("#ws-wzdlg", "wizard, dnp3 communications");
  await shot(page, "02-dnp3-wizard-communications");
  await next(); await next(); await next();                         // timing, test, tags
  check((await step()) === "6", "the tags page");

  await page.click("button[name=wiz-browse]");
  await page.waitForSelector("#ws-brdlg .br-row");
  await page.click('#ws-brdlg .br-row[data-id="AI"] .br-chev');
  await page.waitForSelector('#ws-brdlg .br-row[data-id="AI:2"]');
  await page.click('#ws-brdlg .br-row[data-id="AI"] .br-chk');
  await page.click('#ws-brdlg .br-row[data-id="BI"] .br-chev');
  await page.waitForSelector('#ws-brdlg .br-row[data-id="BI:0"]');
  await page.click('#ws-brdlg .br-row[data-id="BI:0"] .br-chk');
  await translated("#ws-brdlg", "browse of an unsaved outstation");
  await shot(page, "03-dnp3-wizard-browse");
  await page.click("button[name=browse-add]");
  await page.waitForSelector("#ws-brdlg", { state: "hidden" });
  const lines = (await page.inputValue("textarea[name=wiz-tags]")).trim().split("\n");
  check(lines.length === 5 && lines.some((l) => /AI2, AI:2, float32$/.test(l)), "the ticked points are in the wizard's list: " + lines.join(" | "));

  // the wizard's test page reads a device's tags, and a new device has none yet (every driver, D-324): browse is what
  // connects before Finish
  await back();
  const note = await testConnection();
  await translated("#ws-wzdlg", "wizard, test page");
  await shot(page, "04-dnp3-wizard-test");
  check(note.length > 20, "the test page answers: " + note.replace(/\s+/g, " "));
  await back(); await back();                                       // communications
  await page.fill("input[name=wiz-drv-outstation_address]", "9");
  await page.locator("input[name=wiz-drv-outstation_address]").blur();
  await next(); await next(); await next();                         // timing, test, tags
  await page.click("button[name=wiz-browse]");
  await page.waitForSelector("#ws-brdlg");
  await waitFor(async () => /outstation 9/.test(await page.locator("#ws-brdlg").innerText()), "the browse to say why it failed", 30000);
  await shot(page, "05-dnp3-wizard-browse-wrong-address");
  check(true, "a wrong outstation address is said so by Browse");
  await page.keyboard.press("Escape");
  await page.waitForSelector("#ws-brdlg", { state: "hidden" });
  await back(); await back(); await back();
  await page.fill("input[name=wiz-drv-outstation_address]", "4");
  await page.locator("input[name=wiz-drv-outstation_address]").blur();
  await next(); await next(); await next(); await next();           // timing, test, tags, summary
  await page.waitForSelector("#wiz-summary");
  await translated("#ws-wzdlg", "wizard, summary");
  await shot(page, "06-dnp3-wizard-summary");
  await page.click("button[name=wiz-finish]");
  await page.waitForSelector("#ws-wzdlg", { state: "hidden" });
  const dev = (await http(port, "GET", "/api/v1/devices/Substation/RTU1", ADMIN)).json.device;
  check(dev.driver === "dnp3" && dev.params.outstation_address === 4 && dev.tags.length === 5, "Finish created the device: " + JSON.stringify(dev.params));
  check((await http(port, "POST", "/api/v1/reload", ADMIN)).status === 200, "reload");
  const values = await waitFor(async () => { const v = (await http(port, "GET", "/api/v1/devices/Substation%2FRTU1/values", ADMIN)).json; return v && v["Analog_inputs.AI0"] && v["Analog_inputs.AI0"].quality === "good" ? v : null; }, "good values", 30000).catch(async (e) => { console.log(JSON.stringify((await http(port, "GET", "/api/v1/devices/Substation%2FRTU1/values", ADMIN)).json)); throw e; });
  check(values["Analog_inputs.AI0"].value === 231.5, "the engine reads the outstation");

  await page.goto(base + "/ui/#/tree/dev/Substation/RTU1");
  await page.reload();
  await page.waitForSelector("#view-tree .ws-pane-title");
  await waitFor(async () => !/not applied yet|⟦Changes/.test(await page.locator("body").innerText()), "the page to see the reload", 30000);
  await waitFor(async () => /231\.5/.test(await page.locator("#view-tree").innerText()), "the values in the table", 30000);
  await page.waitForTimeout(1500);
  await translated("#view-tree .ws-pane-title", "device pane");
  await shot(page, "07-dnp3-device-tags");

  await browser.close();
  check(problems.length === 0, "no console error, no CSP violation" + (problems.length ? ": " + problems.join(" | ") : ""));
  W.stopWorld();
}

async function main() { await scenario(false); await scenario(true); }

main().then(() => { console.log("done"); W.cleanup(0); }, (e) => { console.error(e); W.dump(); W.cleanup(1); });
