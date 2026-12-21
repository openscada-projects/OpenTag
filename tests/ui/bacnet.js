// Browser test of the web UI with a BACnet/IP device (the bacnet_ip driver), against a live engine.
//
//   cargo build -p opentag-engine && cargo build -p opentag-testkit --example bacnet_sim
//   node tests/ui/bacnet.js <opentag-engine> <bacnet_sim> [screenshot-dir]
//
// It reads a polled and a COV tag in the project tree, browses the device (object-type folders, object names, units),
// adds the ticked objects with their descriptions, checks addresses in the address help, and makes a second device
// with the New Device wizard: the driver's settings, browsing the not yet saved device (which connects to it), Finish. Run once in
// English with screenshots and once in a pseudo language, where every visible string must come from the string table.
// Needs Playwright (`PW_CHANNEL=chrome` for the installed Chrome).
"use strict";
const W = require("./live_world");
const { check, shot, http, waitFor, problems, ADMIN } = W;

async function scenario(pseudo) {
  console.log(pseudo ? "-- pseudo language: every string comes from the table" : "-- English: the flow, with screenshots");
  if (W.shots) W.fs.mkdirSync(W.shots, { recursive: true });
  W.setShooting(!pseudo);
  const world = await W.startBacnetWorld();
  const { port, base, tags } = world;
  const browser = await W.launch();
  const ctx = await W.newContext(browser, pseudo);
  const page = await ctx.newPage();
  W.watch(page, "ui");
  const data = await W.collectData(page);
  for (const typed of ["AHU2", "bacnet_ip", "127.0.0.1", "device_instance", "AI", "AV", "PRIORITY"]) data.add(typed);
  const translated = W.translator(page, data, pseudo);
  await W.login(page, base);

  // ---------------------------------------------------------------- the device and its values
  await page.goto(base + "/ui/#/tree/dev/BMS/AHU1");
  await page.waitForSelector("button[name=browse-tags]:not([disabled])");
  await waitFor(async () => {
    const v = (await http(port, "GET", "/api/v1/devices/BMS/AHU1/values", ADMIN)).json;
    const text = JSON.stringify(v);
    return text.includes("ZoneTemp") && text.includes("FanRunning") && !text.includes("bad_comm");
  }, "the first values", 20000);
  await page.waitForTimeout(1500);
  await shot(page, "01-device-values");

  // ---------------------------------------------------------------- browse
  await page.click("button[name=browse-tags]");
  await page.waitForSelector('#ws-brdlg .br-row[data-id="AnalogInput"]');
  check((await page.locator("#ws-brdlg .br-row").count()) === 6, "a folder per object type the device has (six)");
  check(/Schedule/.test(await page.locator("#ws-brdlg .br-notes").first().innerText()), "other objects are counted in a note");
  await page.click('#ws-brdlg .br-row[data-id="AnalogInput"] .br-chev');
  await page.waitForSelector('#ws-brdlg .br-row[data-id="AI:2"]');
  const outside = page.locator('#ws-brdlg .br-row[data-id="AI:2"]');
  check((await outside.locator(".br-name").innerText()) === "OutsideTemp", "an object is shown by its name");
  check((await outside.locator(".br-desc").innerText()) === "OutsideTemp description [°C]", "with its description and unit");
  check((await page.locator('#ws-brdlg .br-row[data-id="AI:1"] .st-duplicate').count()) === 1, "an address the device has a tag for is marked");
  await translated("#ws-brdlg", "browse dialog, BACnet");
  await shot(page, "02-browse-objects");
  await page.click('#ws-brdlg .br-row[data-id="AI:2"] .br-chk');
  await page.click('#ws-brdlg .br-row[data-id="AnalogValue"] .br-chk');                    // a folder not opened yet
  await page.waitForSelector('#ws-brdlg .br-row[data-id="AV:4"]');
  await page.click('#ws-brdlg .br-row[data-id="MultiStateValue"] .br-chk');
  await page.waitForSelector('#ws-brdlg .br-row[data-id="MV:4"]');
  await shot(page, "03-browse-selected");
  await page.click("button[name=browse-add]");
  await page.waitForSelector("#browse-review tbody tr");
  check((await page.locator("#browse-review tbody tr").count()) === 4, "four tags are reviewed");
  // the rows exist before the dry run of tags:generate has answered; "Add" is enabled only once it has (brCanApply), and only then do the rows carry a status
  await page.waitForSelector("button[name=browse-apply]:not([disabled])", { timeout: 15000 });
  check((await page.locator("#browse-review .st-new").count()) === 4, "all four plan");
  await translated("#ws-brdlg", "browse review, BACnet");
  await shot(page, "04-browse-review");
  await page.click("button[name=browse-apply]");
  await page.waitForSelector("#ws-brdlg", { state: "hidden" });
  const saved = await tags("BMS/AHU1");
  const flow = saved.find((t) => t.address === "AV:4");
  check(saved.length === 6 && flow && flow.dtype === "float32", "the tags are saved with their addresses");
  check(flow.name === "AnalogValue.SupplyFlow" && /SupplyFlow description \[cfm\]/.test(flow.description), `named by the object, described with the unit: ${flow.name} / ${flow.description}`);
  check(saved.find((t) => t.address === "MV:4").dtype === "uint32", "a multistate value is a state number");

  // ---------------------------------------------------------------- address help
  // adding tags makes the page drop what it knows of the configuration, twice: when it applies the change, and again when the project
  // revision it reads next differs from the one it held (loadConfig). A dialog opened before the second drop is settled knows no driver.
  // So wait for the page to hold the engine's current revision and the device's configuration read after that.
  await waitFor(async () => {
    const revision = (await http(port, "GET", "/api/v1/devices", ADMIN)).json.revision;
    return page.evaluate((rev) => { const d = window.Alpine.$data(document.querySelector("#view-tree")), c = d.cfg["BMS/AHU1"]; return d.cfgRevision === rev && !!(c && c.driver); }, revision);
  }, "the device's configuration at the project's current revision", 15000);
  await page.click("button[name=generate-many]");
  await page.click("button[name=gen-help]");
  await page.waitForSelector("#ws-ahdlg");
  await waitFor(async () => /AI:1/.test(await page.locator("#ws-ahdlg").innerText()), "the driver's address help", 15000);     // asked for when first shown
  check(true, "the help shows BACnet addresses");
  await page.fill("input[name=help-address]", "AV:3.PV");
  await page.selectOption("#ws-ahdlg select", "float32");
  await page.click("button[name=help-check]");
  await page.waitForSelector("#ws-ahdlg p.ok");
  await translated("#ws-ahdlg", "address help, BACnet");
  await shot(page, "05-address-help");
  await page.fill("input[name=help-address]", "AV:3 PRIORITY 8");
  await page.click("button[name=help-check]");
  await page.waitForSelector("#ws-ahdlg p.error");
  check(/only reads/.test(await page.locator("#ws-ahdlg p.error").innerText()), "a write modifier is refused with the reason");

  // ---------------------------------------------------------------- the New Device wizard
  await page.goto(base + "/ui/#/tree/ch/BMS");
  await page.reload();
  await page.waitForSelector("#view-tree .tb-btn:not([disabled])");
  await page.locator("#view-tree .tb-btn").nth(1).click();
  await page.waitForSelector("#ws-wzdlg");
  const step = async () => { await page.waitForTimeout(150); return (await page.locator("#ws-wzdlg .wz-step.on .wz-n").innerText()).trim(); };
  const next = async () => { await page.click("button[name=wiz-next]"); await page.waitForTimeout(150); };
  await page.fill("input[name=wiz-device-name]", "AHU2");
  await next();
  await page.click("button[name=wiz-driver-bacnet_ip]");
  await translated("#ws-wzdlg", "wizard, driver page");
  await shot(page, "06-wizard-driver");
  await next();
  check((await page.inputValue("input[name=wiz-port]")) === "47808", "a BACnet device starts with port 47808");
  await page.fill("input[name=wiz-host]", "127.0.0.1");
  await page.fill("input[name=wiz-port]", String(world.simPort));
  await page.waitForSelector("#ws-wzdlg input[name=wiz-drv-device_instance]");
  await page.fill("input[name=wiz-drv-device_instance]", "1234");
  await page.locator("input[name=wiz-drv-device_instance]").blur();
  await page.selectOption("select[name=wiz-drv-read_method]", "single");
  await page.selectOption("select[name=wiz-drv-segmentation]", "false");
  await page.selectOption("select[name=wiz-drv-read_method]", "");   // back to the default: the key is removed
  await translated("#ws-wzdlg", "wizard, communications page");
  await shot(page, "07-wizard-communications");
  await next();
  await next();                                                    // the test page: passed over until there are tags
  await next();
  await page.click("button[name=wiz-browse]");
  await page.waitForSelector('#ws-brdlg .br-row[data-id="AnalogInput"]');
  await page.click('#ws-brdlg .br-row[data-id="AnalogInput"] .br-chk');
  await page.waitForSelector('#ws-brdlg .br-row[data-id="AI:2"]');
  await translated("#ws-brdlg", "browse dialog opened by the wizard");
  await shot(page, "08-wizard-browse");
  await page.click("button[name=browse-add]");
  await page.waitForSelector("#ws-brdlg", { state: "hidden" });
  const lines = (await page.inputValue("textarea[name=wiz-tags]")).trim().split("\n");
  check(lines.length === 2 && lines[0] === "AnalogInput.ZoneTemp, AI:1, float32", "the ticked objects are in the wizard's list: " + lines.join(" | "));
  await shot(page, "09-wizard-tags");
  await next();
  check((await step()) === "7", "the summary");
  await page.click("button[name=wiz-finish]");
  await page.waitForSelector("#ws-wzdlg", { state: "hidden" });
  const made = (await http(port, "GET", "/api/v1/devices/BMS/AHU2", ADMIN)).json.device;
  check(made.driver === "bacnet_ip" && made.params.device_instance === 1234 && made.tags.length === 2, "Finish created the device with its settings and tags");
  check(made.params.segmentation === false && !("read_method" in made.params), "and the choices made in the fields, a default one removed again: " + JSON.stringify(made.params));
  check(made.tags[1].description === "OutsideTemp description [°C]", "and the descriptions the browse found: " + made.tags[1].description);

  await browser.close();
  check(problems.length === 0, "no console error, no CSP violation" + (problems.length ? ": " + problems.join(" | ") : ""));
  W.stopWorld();
}

async function main() { await scenario(false); await scenario(true); }

main().then(() => { console.log("done"); W.cleanup(0); }, (e) => { console.error(e); W.dump(); W.cleanup(1); });
