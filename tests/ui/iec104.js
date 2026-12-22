// Browser test of the web UI with an IEC 60870-5-104 station (the iec104 driver), against a live engine.
//
//   cargo build -p opentag-engine && cargo build -p opentag-testkit --example iec104_sim
//   node tests/ui/iec104.js <opentag-engine> <iec104_sim> [screenshot-dir]
//
// It reads values in the project tree (a float, a breaker, and a spontaneous update), browses the station (one folder per common
// address, one tag per information object with its type and quality), adds the ticked objects, checks addresses in the address
// help (a write is refused), and makes a second device with the New Device wizard: the driver's settings (the timers and the time
// zone), browsing the not yet saved device, Finish. Run once in English with screenshots and once in a pseudo language, where
// every visible string must come from the string table. Needs Playwright (`PW_CHANNEL=chrome` for the installed Chrome).
"use strict";
const W = require("./live_world");
const { check, shot, http, waitFor, problems, ADMIN } = W;

const row = (id) => `#ws-brdlg .br-row[data-id="${id}"]`;

async function scenario(pseudo) {
  console.log(pseudo ? "-- pseudo language: every string comes from the table" : "-- English: the flow, with screenshots");
  if (W.shots) W.fs.mkdirSync(W.shots, { recursive: true });
  W.setShooting(!pseudo);
  const world = await W.startIec104World();
  const { port, base, tags } = world;
  const browser = await W.launch();
  const ctx = await W.newContext(browser, pseudo);
  const page = await ctx.newPage();
  W.watch(page, "ui");
  const data = await W.collectData(page);
  for (const typed of ["T2", "iec104", "127.0.0.1", "common_addresses", "48", "47.1001", "47.1005.IT"]) data.add(typed);
  const translated = W.translator(page, data, pseudo);
  await W.login(page, base);

  // ---------------------------------------------------------------- the device and its values
  await page.goto(base + "/ui/#/tree/dev/PLC/T1");
  await page.waitForSelector("button[name=browse-tags]:not([disabled])");
  await waitFor(async () => {
    const text = JSON.stringify((await http(port, "GET", "/api/v1/devices/PLC/T1/values", ADMIN)).json);
    return /Breaker/.test(text) && text.includes("true") && !text.includes("bad_comm") && !text.includes("bad_config");
  }, "the first values", 20000);
  await page.waitForTimeout(1500);
  await shot(page, "01-device-values");

  // ---------------------------------------------------------------- browse
  await page.click("button[name=browse-tags]");
  await page.waitForSelector(row("47"));
  check(/Common address 47/.test(await page.locator(row("47") + " .br-name").innerText()), "a common address is a folder");
  check(/7 objects/.test(await page.locator(row("47") + " .br-desc").innerText()), "with the number of objects");
  await page.click(row("47") + " .br-chev");
  await page.waitForSelector(row("47.1005"));
  const counter = page.locator(row("47.1005"));
  check((await counter.locator(".br-name").innerText()) === "1005", "an object is named by its address");
  check(/M_IT_NA_1, now 123456/.test(await counter.locator(".br-desc").innerText()), "with its type and its value");
  check(/not_topical|stale/.test(await page.locator(row("47.1006") + " .br-desc").innerText()), "a not topical value says so");
  check(await page.locator(row("47.1001") + " .st-duplicate").isVisible(), "an object the device has a tag for is marked");
  check(!(await page.locator(row("47.1005") + " .st-duplicate").isVisible()), "an object it has no tag for is not marked");
  await page.click(row("48") + " .br-chev");
  await page.waitForSelector(row("48.1"));
  await translated("#ws-brdlg", "browse dialog, IEC 104");
  await shot(page, "02-browse-objects");
  await page.click(row("47.1005") + " .br-chk");
  await page.click(row("47.1004") + " .br-chk");
  await page.click(row("48.1") + " .br-chk");
  await shot(page, "03-browse-selected");
  await page.click("button[name=browse-add]");
  await page.waitForSelector("#browse-review tbody tr");
  await page.waitForSelector("button[name=browse-apply]:not([disabled])", { timeout: 15000 });
  await translated("#ws-brdlg", "browse review, IEC 104");
  await shot(page, "04-browse-review");
  await page.click("button[name=browse-apply]");
  await page.waitForSelector("#ws-brdlg", { state: "hidden" });
  const saved = await tags("PLC/T1");
  const it = saved.find((t) => t.address === "47.1005");
  const dp = saved.find((t) => t.address === "47.1004");
  check(it && it.dtype === "int32" && dp && dp.dtype === "uint16", "the tags are saved with the station's addresses and types: " + JSON.stringify(saved.map((t) => [t.address, t.dtype])));
  check(saved.length === 5, "the three ticked objects are added to the two the device had: " + saved.length);

  // ---------------------------------------------------------------- address help
  await waitFor(async () => {
    const revision = (await http(port, "GET", "/api/v1/devices", ADMIN)).json.revision;
    return page.evaluate((rev) => { const d = window.Alpine.$data(document.querySelector("#view-tree")), c = d.cfg["PLC/T1"]; return d.cfgRevision === rev && !!(c && c.driver); }, revision);
  }, "the device's configuration at the project's current revision", 15000);
  await page.click("button[name=generate-many]");
  await page.click("button[name=gen-help]");
  await page.waitForSelector("#ws-ahdlg");
  await waitFor(async () => /47\.1001/.test(await page.locator("#ws-ahdlg").innerText()), "the driver address help", 15000);
  check(true, "the help shows IEC 104 addresses");
  await page.fill("input[name=help-address]", "47.1005.IT");
  await page.selectOption("#ws-ahdlg select", "int32");
  await page.click("button[name=help-check]");
  await page.waitForSelector("#ws-ahdlg p.ok");
  await translated("#ws-ahdlg", "address help, IEC 104");
  await shot(page, "05-address-help");
  await page.fill("input[name=help-address]", "write:47.1001");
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
  await page.click("button[name=wiz-driver-iec104]");
  await translated("#ws-wzdlg", "wizard, driver page");
  await shot(page, "06-wizard-driver");
  await next();
  check((await page.inputValue("input[name=wiz-port]")) === "2404", "an IEC 104 device starts with port 2404");
  await page.fill("input[name=wiz-host]", "127.0.0.1");
  await page.fill("input[name=wiz-port]", String(world.simPort));
  await page.waitForSelector("#ws-wzdlg input[name=wiz-drv-time_zone]");
  // the list of stations is a typed field (a list of integers within the schema's range), not a JSON edit
  const cas = "input[name=wiz-drv-common_addresses]";
  await page.waitForSelector(cas);
  check((await page.getAttribute(cas, "placeholder")) === "1", "the stations field shows the catalogue default");
  await page.fill(cas, "48, 0");
  await page.locator(cas).blur();
  await waitFor(async () => /common_addresses must be a list of whole numbers/.test(await page.locator("#ws-wzdlg").innerText()), "the refusal of the address 0", 5000);
  check(true, "an address outside 1 to 65534 is refused with the reason");
  await page.fill(cas, "48 abc");
  await page.locator(cas).blur();
  check(/common_addresses must be a list/.test(await page.locator("#ws-wzdlg").innerText()), "a word in the list is refused");
  await page.fill(cas, "48");
  await page.locator(cas).blur();
  await page.click("#ws-wzdlg details.drv-json summary");
  await waitFor(async () => JSON.parse((await page.inputValue("textarea[name=wiz-params]")) || "{}").common_addresses?.[0] === 48, "the JSON box to show the list typed in the field", 5000);
  check(JSON.parse(await page.inputValue("textarea[name=wiz-params]")).common_addresses.length === 1, "the field wrote the list [48] into the settings");
  await translated("#ws-wzdlg", "wizard, communications page");
  await shot(page, "07-wizard-communications");
  await next();
  await next();                                                    // the test page: passed over until there are tags
  await next();
  await page.click("button[name=wiz-browse]");
  await page.waitForSelector(row("48"));
  await page.click(row("48") + " .br-chev");
  await page.waitForSelector(row("48.1"));
  await page.click(row("48.1") + " .br-chk");
  await translated("#ws-brdlg", "browse dialog opened by the wizard");
  await shot(page, "08-wizard-browse");
  await page.click("button[name=browse-add]");
  await page.waitForSelector("#ws-brdlg", { state: "hidden" });
  const lines = (await page.inputValue("textarea[name=wiz-tags]")).trim().split("\n");
  check(lines.length === 1 && /48\.1, float32$/.test(lines[0]), "the ticked object is in the wizard's list: " + lines.join(" | "));
  await shot(page, "09-wizard-tags");
  await next();
  check((await step()) === "7", "the summary");
  await page.click("button[name=wiz-finish]");
  await page.waitForSelector("#ws-wzdlg", { state: "hidden" });
  const made = (await http(port, "GET", "/api/v1/devices/PLC/T2", ADMIN)).json.device;
  check(made.driver === "iec104" && made.tags.length === 1 && made.tags[0].address === "48.1", "Finish created the device with its tag");
  check(JSON.stringify(made.params.common_addresses) === "[48]", "and the stations typed in the field: " + JSON.stringify(made.params));

  await browser.close();
  check(problems.length === 0, "no console error, no CSP violation" + (problems.length ? ": " + problems.join(" | ") : ""));
  W.stopWorld();
}

async function main() { await scenario(false); await scenario(true); }

main().then(() => { console.log("done"); W.cleanup(0); }, (e) => { console.error(e); W.dump(); W.cleanup(1); });
