// Browser test of the browse, auto-generate, generate-many and address-help dialogs (D-241), against a live engine.
//
//   node tests/ui/browse_dialogs.js <opentag-engine> <logix_browse_sim> [screenshot-dir]
//
// `opentag-engine` is the built engine binary (engine/target/debug/opentag-engine) and `logix_browse_sim` the testkit's
// ControlLogix simulator (`cargo build -p opentag-testkit --examples`, then engine/target/debug/examples/logix_browse_sim).
// The script starts, on loopback ports and in a temporary directory: the simulator, a second engine that serves a
// simulator device over its OPC UA server, and the engine under test with an `ab_logix` device, an `opcua_client`
// device and a `modbus_tcp` device. It drives a real Chromium through every dialog, checks what the engine saved, that
// every visible string comes from the string table (a pseudo language wraps each string of en.json in markers), and that
// there is no console error or Content-Security-Policy violation. Needs Playwright (`PW_CHANNEL=chrome` uses the
// installed Chrome instead of a downloaded Chromium). Nothing here reaches a real PLC.
"use strict";
const W = require("./live_world");
const { check, shot, http, waitFor, problems, ADMIN } = W;

async function scenario(pseudo) {
  console.log(pseudo ? "-- pseudo language: every string comes from the table" : "-- English: the flow, with screenshots");
  if (W.shots) W.fs.mkdirSync(W.shots, { recursive: true });
  W.setShooting(!pseudo);
  const world = await W.startWorld();
  const { port, base, tagCount } = world;
  const browser = await W.launch();
  const ctx = await W.newContext(browser, pseudo);
  const page = await ctx.newPage();
  W.watch(page, "ui");
  const data = await W.collectData(page);
  const translated = W.translator(page, data, pseudo);
  await W.login(page, base);

  // ================================================================ browse a Logix controller (UI-09)
  await page.goto(base + "/ui/#/tree/dev/Plant/CLX");
  await page.waitForSelector("button[name=browse-tags]:not([disabled])");
  await shot(page, "01-device-pane-buttons");
  await page.click("button[name=browse-tags]");
  await page.waitForSelector("#ws-brdlg .br-row");
  check((await page.locator("#ws-brdlg .br-row").count()) >= 7, "the controller's top level is listed (programs, tags, arrays)");
  check(await page.locator('#ws-brdlg .br-row[data-id="Program:Main"]').count() === 1, "the program folder is listed");
  check((await page.locator('#ws-brdlg .br-row[data-id="SP"] .st-duplicate').count()) === 1, "a tag the project already has is marked");
  await translated("#ws-brdlg", "browse dialog, root");
  await shot(page, "02-browse-root");
  await page.click('#ws-brdlg .br-row[data-id="Program:Main"] .br-chev');
  await page.waitForSelector('#ws-brdlg .br-row[data-id="Program:Main.Count"]');
  await page.click('#ws-brdlg .br-row[data-id="Levels"] .br-chev');
  await page.waitForSelector('#ws-brdlg .br-row[data-id="Levels[3]"]');
  await page.click('#ws-brdlg .br-row[data-id="Program:Main"] .br-chk');          // the whole program
  await page.click('#ws-brdlg .br-row[data-id="Levels[0]"] .br-chk');
  await page.click('#ws-brdlg .br-row[data-id="Levels[2]"] .br-chk');
  await page.click('#ws-brdlg .br-row[data-id="Flow"] .br-chk');
  check((await page.locator("#ws-brdlg .br-bar .small.muted, #ws-brdlg .br-bar span.muted").first().innerText()).includes("6"), "six tags are selected (three of the program, two elements, Flow)");
  await shot(page, "03-browse-tree-selected");
  await page.click("button[name=browse-add]");
  await page.waitForSelector("#browse-review tbody tr");
  check((await page.locator("#browse-review tbody tr").count()) === 6, "the review lists the six tags");
  const names = await page.locator('#browse-review input[type=text]').evaluateAll((els) => els.map((e) => e.value));
  check(names.includes("Main.Count") && names.includes("Levels[2]") && names.includes("Flow"), "names follow the tree: " + names.join(", "));
  await translated("#ws-brdlg", "browse dialog, review");
  await shot(page, "04-browse-review");
  await page.click("button[name=browse-apply]");
  await page.waitForSelector("#ws-brdlg", { state: "hidden" });
  check((await tagCount("Plant/CLX")) === 7, "the engine saved the six tags next to the existing one");
  const audit = W.fs.readFileSync(W.path.join(world.tmp, "main", "audit.jsonl"), "utf8");
  check(audit.includes("tag.generate"), "the change is in the audit log");

  // ================================================================ auto-generate (DEV-12)
  await page.click("button[name=auto-generate]");
  await page.waitForSelector("#browse-review tbody tr");
  await translated("#ws-brdlg", "auto-generate dialog");
  await shot(page, "05-auto-generate-review");
  const total = await page.locator("#browse-review tbody tr").count();
  check(total >= 6, `auto-generate proposes the tags the project lacks (${total})`);
  await page.click("button[name=browse-apply]");
  await page.waitForSelector("#ws-brdlg", { state: "hidden" });
  const after = await tagCount("Plant/CLX");
  check(after === 7 + total, `auto-generate added them (${after})`);

  // ================================================================ browse an OPC UA server
  await page.goto(base + "/ui/#/tree/dev/Plant/UA");
  await page.waitForSelector("button[name=browse-tags]:not([disabled])");
  await page.click("button[name=browse-tags]");
  await page.waitForSelector("#ws-brdlg .br-row");
  await shot(page, "06-browse-opcua-root");
  for (const id of ["ns=2;s=Site", "ns=2;s=Site.PLC", "ns=2;s=Site.PLC.Pump", "ns=2;s=Site.PLC.Tank"]) {
    await page.click(`#ws-brdlg .br-row[data-id="${id}"] .br-chev`);
    await page.waitForSelector(`#ws-brdlg .br-row[data-parent-of="${id}"], #ws-brdlg .br-row[data-id^="${id}."]`);
  }
  await page.waitForSelector('#ws-brdlg .br-row[data-id="ns=2;s=Site.PLC.Pump.Speed"]');
  await translated("#ws-brdlg", "browse dialog, OPC UA");
  await shot(page, "07-browse-opcua-tree");
  await page.click('#ws-brdlg .br-row[data-id="ns=2;s=Site.PLC.Pump.Speed"] .br-chk');
  await page.click('#ws-brdlg .br-row[data-id="ns=2;s=Site.PLC.Pump.Starts"] .br-chk');
  await page.click("button[name=browse-add]");
  await page.waitForSelector("#browse-review tbody tr");
  await shot(page, "08-browse-opcua-review");
  await page.click("button[name=browse-apply]");
  await page.waitForSelector("#ws-brdlg", { state: "hidden" });
  check((await tagCount("Plant/UA")) === 2, "two OPC UA tags were saved with their NodeIds");
  const uaTags = (await http(port, "GET", "/api/v1/devices/Plant/UA/tags", ADMIN)).json.tags;
  check(uaTags.every((t) => t.address.startsWith("ns=")), "their addresses are NodeIds: " + uaTags.map((t) => t.address).join(", "));

  // ================================================================ a protocol with no browse service (Modbus)
  await page.goto(base + "/ui/#/tree/dev/Plant/MB");
  await page.waitForSelector("button[name=generate-many]");
  await waitFor(async () => (await page.locator("button[name=browse-tags]").getAttribute("title")) !== "", "the reason Modbus cannot browse", 10000);
  check(await page.locator("button[name=browse-tags]").isDisabled(), "Browse tags is disabled for a Modbus device");
  await shot(page, "09-modbus-no-browse");

  // ================================================================ generate many tags (UI-10)
  await page.click("button[name=generate-many]");
  await page.waitForSelector("#ws-gndlg");
  await page.fill("input[name=gen-name]", "Reg{n}");
  await page.fill("input[name=gen-group]", "Holding");
  await page.selectOption("select[name=gen-dtype]", "uint16");
  await page.fill("input[name=gen-from-1]", "400001");
  await page.fill("input[name=gen-to-1]", "400006");
  await page.click("button[name=gen-preview]");
  await page.waitForSelector("#gen-preview tbody tr");
  check((await page.locator("#gen-preview tbody tr").count()) === 6, "the preview lists six tags");
  check((await page.locator("#gen-preview .st-new").count()) === 6, "all six are valid");
  await translated("#ws-gndlg", "generate dialog");
  await shot(page, "10-generate-preview");
  await page.fill("input[name=gen-text-0]", "x");             // an address the driver cannot read
  await page.click("button[name=gen-preview]");
  await page.waitForSelector("#gen-preview .st-invalid");
  check((await page.locator("#gen-preview .st-invalid").count()) === 6, "a bad address is marked invalid with the driver's reason");
  await shot(page, "11-generate-invalid");
  await page.fill("input[name=gen-text-0]", "");
  await page.click("button[name=gen-preview]");
  await page.waitForSelector("#gen-preview .st-new");
  await page.click("button[name=gen-apply]");
  await page.waitForSelector("#ws-gndlg", { state: "hidden" });
  check((await tagCount("Plant/MB")) === 6, "the six generated tags are saved");
  const gen = (await http(port, "GET", "/api/v1/devices/Plant/MB/tags", ADMIN)).json.tags;
  check(gen[0].name === "Holding.Reg1" && gen[0].address === "400001" && gen[5].address === "400006", "names and addresses follow the pattern");

  // ================================================================ address help (UI-07)
  await page.keyboard.press("Escape");
  await page.click("body", { position: { x: 5, y: 5 } });
  await page.evaluate(() => { location.hash = "#/tree/dev/Plant/MB"; });
  await page.click("button[name=generate-many]");
  await page.click("button[name=gen-help]");
  await page.waitForSelector("#ws-ahdlg");
  await page.fill("input[name=help-address]", "400001");
  await page.click("button[name=help-check]");
  await page.waitForSelector("#ws-ahdlg p.ok");
  await translated("#ws-ahdlg", "address help");
  await shot(page, "12-address-help-ok");
  await page.fill("input[name=help-address]", "not an address");
  await page.click("button[name=help-check]");
  await page.waitForSelector("#ws-ahdlg p.error");
  check((await page.locator("#ws-ahdlg p.error").innerText()).length > 10, "a bad address says why");
  await shot(page, "13-address-help-bad");

  await browser.close();
  check(problems.length === 0, "no console error, no CSP violation" + (problems.length ? ": " + problems.join(" | ") : ""));
  W.stopWorld();
}

async function main() { await scenario(false); await scenario(true); }

main().then(() => { console.log("done"); W.cleanup(0); }, (e) => { console.error(e); W.dump(); W.cleanup(1); });
