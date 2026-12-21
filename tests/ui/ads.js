// Browser test of the web UI with a TwinCAT device (the ads driver), against a live engine.
//
//   cargo build -p opentag-engine && cargo build -p opentag-testkit --example ads_sim
//   node tests/ui/ads.js <opentag-engine> <ads_sim> [screenshot-dir]
//
// It reads values in the project tree, browses the PLC's symbol table (programs, a structure, an array, comments and types),
// adds the ticked symbols, checks addresses in the address help (a write is refused), and makes a second device with the New
// Device wizard: the driver's settings (the AMS NetId and port; nothing secret), browsing the not yet saved device, Finish.
// Run once in English with screenshots and once in a pseudo language, where every visible string must come from the string
// table. Needs Playwright (`PW_CHANNEL=chrome` for the installed Chrome).
"use strict";
const W = require("./live_world");
const { check, shot, http, waitFor, problems, ADMIN } = W;

const row = (id) => `#ws-brdlg .br-row[data-id="${id}"]`;

async function scenario(pseudo) {
  console.log(pseudo ? "-- pseudo language: every string comes from the table" : "-- English: the flow, with screenshots");
  if (W.shots) W.fs.mkdirSync(W.shots, { recursive: true });
  W.setShooting(!pseudo);
  const world = await W.startAdsWorld();
  const { port, base, tags } = world;
  const browser = await W.launch();
  const ctx = await W.newContext(browser, pseudo);
  const page = await ctx.newPage();
  W.watch(page, "ui");
  const data = await W.collectData(page);
  for (const typed of ["T2", "ads", "127.0.0.1", "ams_net_id", "MAIN.nCounter", "0x4020:100"]) data.add(typed);
  const translated = W.translator(page, data, pseudo);
  await W.login(page, base);

  // ---------------------------------------------------------------- the device and its values
  await page.goto(base + "/ui/#/tree/dev/PLC/T1");
  await page.waitForSelector("button[name=browse-tags]:not([disabled])");
  await waitFor(async () => {
    const text = JSON.stringify((await http(port, "GET", "/api/v1/devices/PLC/T1/values", ADMIN)).json);
    return text.includes("1450") && !text.includes("bad_comm");
  }, "the first values", 20000);
  await page.waitForTimeout(1500);
  await shot(page, "01-device-values");

  // ---------------------------------------------------------------- browse
  await page.click("button[name=browse-tags]");
  await page.waitForSelector(row("MAIN"));
  check((await page.locator(row("MAIN") + " .br-name").innerText()) === "MAIN", "a program is a folder");
  await page.click(row("MAIN") + " .br-chev");
  await page.waitForSelector(row("MAIN.nCounter"));
  const counter = page.locator(row("MAIN.nCounter"));
  check((await counter.locator(".br-name").innerText()) === "nCounter", "a variable is named without its program");
  check(/UDINT: counts every scan/.test(await counter.locator(".br-desc").innerText()), "with its IEC type and the comment of the PLC program");
  check(await page.locator(row("MAIN.rTemperature") + " .st-duplicate").isVisible(), "a symbol the device has a tag for is marked");
  check(!(await page.locator(row("MAIN.nCounter") + " .st-duplicate").isVisible()), "a symbol it has no tag for is not marked");
  await page.click(row("MAIN.stPump") + " .br-chev");
  await page.waitForSelector(row("MAIN.stPump.nStarts"));
  check(await page.locator(row("MAIN.stPump.rSpeed") + " .st-duplicate").isVisible(), "a structure member the device has a tag for is marked");
  await page.click(row("MAIN.aLevels") + " .br-chev");
  await page.waitForSelector(row("MAIN.aLevels[2]"));
  check((await page.locator(row("MAIN.aLevels[2]") + " .br-name").innerText()) === "[2]", "an array element is listed by its index");
  await page.click(row("GVL") + " .br-chev");
  await page.waitForSelector(row("GVL.sName"));
  await translated("#ws-brdlg", "browse dialog, ADS");
  await shot(page, "02-browse-symbols");
  await page.click(row("MAIN.nCounter") + " .br-chk");
  await page.click(row("MAIN.stPump.nStarts") + " .br-chk");
  await page.click(row("MAIN.aLevels[2]") + " .br-chk");
  await page.click(row("GVL.sName") + " .br-chk");
  await shot(page, "03-browse-selected");
  await page.click("button[name=browse-add]");
  await page.waitForSelector("#browse-review tbody tr");
  await page.waitForSelector("button[name=browse-apply]:not([disabled])", { timeout: 15000 });
  await translated("#ws-brdlg", "browse review, ADS");
  await shot(page, "04-browse-review");
  await page.click("button[name=browse-apply]");
  await page.waitForSelector("#ws-brdlg", { state: "hidden" });
  const saved = await tags("PLC/T1");
  const name = saved.find((t) => t.address === "GVL.sName");
  const level = saved.find((t) => t.address === "MAIN.aLevels[2]");
  check(name && name.dtype === "string" && level && level.dtype === "int16", "the tags are saved with the PLC's names and types: " + JSON.stringify(saved.map((t) => [t.address, t.dtype])));
  check(saved.length === 6, "the four ticked symbols are added to the two the device had: " + saved.length);

  // ---------------------------------------------------------------- address help
  await waitFor(async () => {
    const revision = (await http(port, "GET", "/api/v1/devices", ADMIN)).json.revision;
    return page.evaluate((rev) => { const d = window.Alpine.$data(document.querySelector("#view-tree")), c = d.cfg["PLC/T1"]; return d.cfgRevision === rev && !!(c && c.driver); }, revision);
  }, "the device's configuration at the project's current revision", 15000);
  await page.click("button[name=generate-many]");
  await page.click("button[name=gen-help]");
  await page.waitForSelector("#ws-ahdlg");
  await waitFor(async () => /MAIN\.nCounter/.test(await page.locator("#ws-ahdlg").innerText()), "the driver address help", 15000);
  check(true, "the help shows ADS addresses");
  await page.fill("input[name=help-address]", "0x4020:100");
  await page.selectOption("#ws-ahdlg select", "uint16");
  await page.click("button[name=help-check]");
  await page.waitForSelector("#ws-ahdlg p.ok");
  await translated("#ws-ahdlg", "address help, ADS");
  await shot(page, "05-address-help");
  await page.fill("input[name=help-address]", "write:MAIN.nCounter");
  await page.click("button[name=help-check]");
  await page.waitForSelector("#ws-ahdlg p.error");
  check(/only reads/.test(await page.locator("#ws-ahdlg p.error").innerText()), "a write is refused with the reason");

  // ---------------------------------------------------------------- the New Device wizard
  await page.goto(base + "/ui/#/tree/ch/PLC");
  await page.reload();
  await page.waitForSelector("#view-tree .tb-btn:not([disabled])");
  await page.locator("#view-tree .tb-btn").nth(1).click();
  await page.waitForSelector("#ws-wzdlg");
  const step = async () => { await page.waitForTimeout(150); return (await page.locator("#ws-wzdlg .wz-step.on .wz-n").innerText()).trim(); };
  const next = async () => { await page.click("button[name=wiz-next]"); await page.waitForTimeout(150); };
  await page.fill("input[name=wiz-device-name]", "T2");
  await next();
  await page.click("button[name=wiz-driver-ads]");
  await translated("#ws-wzdlg", "wizard, driver page");
  await shot(page, "06-wizard-driver");
  await next();
  check((await page.inputValue("input[name=wiz-port]")) === "48898", "an ADS device starts with port 48898");
  await page.fill("input[name=wiz-host]", "127.0.0.1");
  await page.fill("input[name=wiz-port]", String(world.simPort));
  await page.waitForSelector("#ws-wzdlg input[name=wiz-drv-ams_net_id]");
  for (const key of ["update_mode", "notify_cycle_ms", "notify_max_delay_ms", "notify_max_bytes", "keepalive_s", "notify_check_s"]) {
    check((await page.locator(`[name=wiz-drv-${key}]`).count()) === 1, "the driver setting " + key + " is a form field");
  }
  await page.fill("input[name=wiz-drv-ams_net_id]", "127.0.0.1.1.1");
  await page.locator("input[name=wiz-drv-ams_net_id]").blur();
  await page.fill("input[name=wiz-drv-ams_port]", "851");
  await page.locator("input[name=wiz-drv-ams_port]").blur();
  await page.fill("input[name=wiz-drv-source_port]", "32999");
  await page.locator("input[name=wiz-drv-source_port]").blur();
  await translated("#ws-wzdlg", "wizard, communications page");
  await shot(page, "07-wizard-communications");
  await next();
  await next();                                                    // the test page: passed over until there are tags
  await next();
  await page.click("button[name=wiz-browse]");
  await page.waitForSelector(row("GVL"));
  await page.click(row("GVL") + " .br-chev");
  await page.waitForSelector(row("GVL.sName"));
  await page.click(row("GVL.sName") + " .br-chk");
  await translated("#ws-brdlg", "browse dialog opened by the wizard");
  await shot(page, "08-wizard-browse");
  await page.click("button[name=browse-add]");
  await page.waitForSelector("#ws-brdlg", { state: "hidden" });
  const lines = (await page.inputValue("textarea[name=wiz-tags]")).trim().split("\n");
  check(lines.length === 1 && /GVL\.sName, string$/.test(lines[0]), "the ticked symbol is in the wizard's list: " + lines.join(" | "));
  await shot(page, "09-wizard-tags");
  await next();
  check((await step()) === "7", "the summary");
  await page.click("button[name=wiz-finish]");
  await page.waitForSelector("#ws-wzdlg", { state: "hidden" });
  const made = (await http(port, "GET", "/api/v1/devices/PLC/T2", ADMIN)).json.device;
  check(made.driver === "ads" && made.tags.length === 1 && made.tags[0].address === "GVL.sName", "Finish created the device with its tag");
  check(made.params.ams_net_id === "127.0.0.1.1.1" && made.params.ams_port === 851 && made.params.source_port === 32999, "and the AMS settings typed in the fields: " + JSON.stringify(made.params));

  await browser.close();
  check(problems.length === 0, "no console error, no CSP violation" + (problems.length ? ": " + problems.join(" | ") : ""));
  W.stopWorld();
}

async function main() { await scenario(false); await scenario(true); }

main().then(() => { console.log("done"); W.cleanup(0); }, (e) => { console.error(e); W.dump(); W.cleanup(1); });
