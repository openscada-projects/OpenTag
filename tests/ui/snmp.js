// Browser test of the web UI with an SNMP device (the snmp driver), against a live engine.
//
//   cargo build -p opentag-engine && cargo build -p opentag-testkit --example snmp_sim
//   node tests/ui/snmp.js <opentag-engine> <snmp_sim> [screenshot-dir]
//
// It reads a name and a counter in the project tree, browses the agent (the folders below mib-2, a column with a tag per row),
// adds the ticked objects, checks addresses in the address help (a write is refused), and makes a second device with the New
// Device wizard: the driver's settings (the community is the name of an environment variable, never the secret), browsing the
// not yet saved device, Finish. Run once in English with screenshots and once in a pseudo language, where every visible string
// must come from the string table. Needs Playwright (`PW_CHANNEL=chrome` for the installed Chrome).
"use strict";
const W = require("./live_world");
const { check, shot, http, waitFor, problems, ADMIN } = W;

async function scenario(pseudo) {
  console.log(pseudo ? "-- pseudo language: every string comes from the table" : "-- English: the flow, with screenshots");
  if (W.shots) W.fs.mkdirSync(W.shots, { recursive: true });
  W.setShooting(!pseudo);
  const world = await W.startSnmpWorld();
  const { port, base, tags } = world;
  const browser = await W.launch();
  const ctx = await W.newContext(browser, pseudo);
  const page = await ctx.newPage();
  W.watch(page, "ui");
  const data = await W.collectData(page);
  for (const typed of ["SW2", "snmp", "127.0.0.1", "community_env", "sysUpTime.0", "next:ifDescr"]) data.add(typed);
  const translated = W.translator(page, data, pseudo);
  await W.login(page, base);

  // ---------------------------------------------------------------- the device and its values
  await page.goto(base + "/ui/#/tree/dev/NET/SW1");
  await page.waitForSelector("button[name=browse-tags]:not([disabled])");
  await waitFor(async () => {
    const text = JSON.stringify((await http(port, "GET", "/api/v1/devices/NET/SW1/values", ADMIN)).json);
    return text.includes("sw-1") && !text.includes("bad_comm");
  }, "the first values", 20000);
  await page.waitForTimeout(1500);
  await shot(page, "01-device-values");

  // ---------------------------------------------------------------- browse
  await page.click("button[name=browse-tags]");
  await page.waitForSelector('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.1"]');
  check((await page.locator('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.1"] .br-name').innerText()) === "system", "a folder is named by the MIB name");
  await page.click('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.1"] .br-chev');
  await page.waitForSelector('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.1.5.0"]');
  const name = page.locator('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.1.5.0"]');
  check((await name.locator(".br-name").innerText()) === "sysName", "a scalar is shown without its instance .0");
  check(/OCTET STRING: sw-1/.test(await name.locator(".br-desc").innerText()), "with the type and the text it holds");
  check(!(await page.locator('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.1.5.0"] .st-duplicate').isVisible()), "a name the device has no tag for is not marked");
  await page.click('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.2"] .br-chev');
  await page.waitForSelector('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.2.2"]');
  await page.click('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.2.2"] .br-chev');
  await page.waitForSelector('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.2.2.1"]');
  await page.click('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.2.2.1"] .br-chev');
  await page.waitForSelector('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.2.2.1.10"]');
  await page.click('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.2.2.1.10"] .br-chev');
  await page.waitForSelector('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.2.2.1.10.2"]');
  check(await page.locator('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.2.2.1.10.1"] .st-duplicate').isVisible(), "an address the device has a tag for is marked");
  check((await page.locator('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.2.2.1.10.2"] .br-name').innerText()) === "ifInOctets_2", "a table row is a tag named by column and index");
  await translated("#ws-brdlg", "browse dialog, SNMP");
  await shot(page, "02-browse-objects");
  await page.click('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.1.5.0"] .br-chk');
  await page.click('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.2.2.1.10.2"] .br-chk');
  await page.click('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.2.2.1.10.3"] .br-chk');
  await shot(page, "03-browse-selected");
  await page.click("button[name=browse-add]");
  await page.waitForSelector("#browse-review tbody tr");
  check((await page.locator("#browse-review tbody tr").count()) === 3, "three tags are reviewed");
  await page.waitForSelector("button[name=browse-apply]:not([disabled])", { timeout: 15000 });
  await translated("#ws-brdlg", "browse review, SNMP");
  await shot(page, "04-browse-review");
  await page.click("button[name=browse-apply]");
  await page.waitForSelector("#ws-brdlg", { state: "hidden" });
  const saved = await tags("NET/SW1");
  const in3 = saved.find((t) => t.address === "1.3.6.1.2.1.2.2.1.10.3");
  check(saved.length === 5 && in3 && in3.dtype === "uint32" && in3.name === "interfaces.ifTable.ifEntry.ifInOctets.ifInOctets_3", "the tags are saved with their addresses and types: " + JSON.stringify(saved.map((t) => t.name)));

  // ---------------------------------------------------------------- address help
  await waitFor(async () => {
    const revision = (await http(port, "GET", "/api/v1/devices", ADMIN)).json.revision;
    return page.evaluate((rev) => { const d = window.Alpine.$data(document.querySelector("#view-tree")), c = d.cfg["NET/SW1"]; return d.cfgRevision === rev && !!(c && c.driver); }, revision);
  }, "the device's configuration at the project's current revision", 15000);
  await page.click("button[name=generate-many]");
  await page.click("button[name=gen-help]");
  await page.waitForSelector("#ws-ahdlg");
  await waitFor(async () => /sysUpTime/.test(await page.locator("#ws-ahdlg").innerText()), "the driver's address help", 15000);
  check(true, "the help shows SNMP addresses");
  await page.fill("input[name=help-address]", "sysUpTime.0");
  await page.selectOption("#ws-ahdlg select", "uint32");
  await page.click("button[name=help-check]");
  await page.waitForSelector("#ws-ahdlg p.ok");
  await translated("#ws-ahdlg", "address help, SNMP");
  await shot(page, "05-address-help");
  await page.fill("input[name=help-address]", "set:1.3.6.1.2.1.1.5.0");
  await page.click("button[name=help-check]");
  await page.waitForSelector("#ws-ahdlg p.error");
  check(/only reads/.test(await page.locator("#ws-ahdlg p.error").innerText()), "a write is refused with the reason");

  // ---------------------------------------------------------------- the New Device wizard
  await page.goto(base + "/ui/#/tree/ch/NET");
  await page.reload();
  await page.waitForSelector("#view-tree .tb-btn:not([disabled])");
  await page.locator("#view-tree .tb-btn").nth(1).click();
  await page.waitForSelector("#ws-wzdlg");
  const step = async () => { await page.waitForTimeout(150); return (await page.locator("#ws-wzdlg .wz-step.on .wz-n").innerText()).trim(); };
  const next = async () => { await page.click("button[name=wiz-next]"); await page.waitForTimeout(150); };
  await page.fill("input[name=wiz-device-name]", "SW2");
  await next();
  await page.click("button[name=wiz-driver-snmp]");
  await translated("#ws-wzdlg", "wizard, driver page");
  await shot(page, "06-wizard-driver");
  await next();
  check((await page.inputValue("input[name=wiz-port]")) === "161", "an SNMP device starts with port 161");
  await page.fill("input[name=wiz-host]", "127.0.0.1");
  await page.fill("input[name=wiz-port]", String(world.simPort));
  await page.waitForSelector("#ws-wzdlg input[name=wiz-drv-community_env]");
  for (const key of ["traps", "trap_port", "trap_bind", "trap_community_env"]) {
    check((await page.locator(`[name=wiz-drv-${key}]`).count()) === 1, "the notification setting " + key + " is a form field");
  }
  await page.selectOption("select[name=wiz-drv-version]", "3");
  await page.selectOption("select[name=wiz-drv-security_level]", "authNoPriv");
  await page.selectOption("select[name=wiz-drv-auth_protocol]", "sha256");
  await page.fill("input[name=wiz-drv-bulk_repetitions]", "7");
  await page.locator("input[name=wiz-drv-bulk_repetitions]").blur();
  await page.selectOption("select[name=wiz-drv-version]", "2c");   // back to a version the simulator answers
  await translated("#ws-wzdlg", "wizard, communications page");
  await shot(page, "07-wizard-communications");
  await next();
  await next();                                                    // the test page: passed over until there are tags
  await next();
  await page.click("button[name=wiz-browse]");
  await page.waitForSelector('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.1"]');
  await page.click('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.1"] .br-chev');
  await page.waitForSelector('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.1.5.0"]');
  await page.click('#ws-brdlg .br-row[data-id="1.3.6.1.2.1.1.5.0"] .br-chk');
  await translated("#ws-brdlg", "browse dialog opened by the wizard");
  await shot(page, "08-wizard-browse");
  await page.click("button[name=browse-add]");
  await page.waitForSelector("#ws-brdlg", { state: "hidden" });
  const lines = (await page.inputValue("textarea[name=wiz-tags]")).trim().split("\n");
  check(lines.length === 1 && lines[0] === "system.sysName, 1.3.6.1.2.1.1.5.0, string", "the ticked object is in the wizard's list: " + lines.join(" | "));
  await shot(page, "09-wizard-tags");
  await next();
  check((await step()) === "7", "the summary");
  await page.click("button[name=wiz-finish]");
  await page.waitForSelector("#ws-wzdlg", { state: "hidden" });
  const made = (await http(port, "GET", "/api/v1/devices/NET/SW2", ADMIN)).json.device;
  check(made.driver === "snmp" && made.tags.length === 1 && !JSON.stringify(made.params).includes("public"), "Finish created the device with its tag and no secret");
  check(made.params.version === "2c" && made.params.security_level === "authNoPriv" && made.params.auth_protocol === "sha256" && made.params.bulk_repetitions === 7,
    "and the version, security level and protocol chosen in the fields: " + JSON.stringify(made.params));

  await browser.close();
  check(problems.length === 0, "no console error, no CSP violation" + (problems.length ? ": " + problems.join(" | ") : ""));
  W.stopWorld();
}

async function main() { await scenario(false); await scenario(true); }

main().then(() => { console.log("done"); W.cleanup(0); }, (e) => { console.error(e); W.dump(); W.cleanup(1); });
