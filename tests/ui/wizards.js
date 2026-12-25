// Browser test of the New Channel and New Device wizards (UI-04, UI-05; D-242), against a live engine.
//
//   node tests/ui/wizards.js <opentag-engine> <logix_browse_sim> [screenshot-dir]
//
// Same world as browse_dialogs.js (tests/ui/live_world.js): a Logix simulator, an OPC UA server and the engine under test.
// It walks the channel wizard page by page (the per-page checks, Back keeping what was typed, Test connection against the
// simulator, browsing the not yet saved device for tags, the summary), checks that nothing is written before Finish, and
// that Finish writes the channel with its device and tags in one audited change. The device wizard then meets the engine's
// own refusals: a tag the driver cannot read and one with a name the project does not allow (shown at the Tags page with
// the reason) and a name that exists (shown at the Identification page). Run once in English with screenshots and once in a
// pseudo language, where every visible string must come from the string table. Needs Playwright (`PW_CHANNEL=chrome` for
// the installed Chrome).
"use strict";
const W = require("./live_world");
const { check, shot, http, waitFor, problems, ADMIN } = W;

async function scenario(pseudo) {
  console.log(pseudo ? "-- pseudo language: every string comes from the table" : "-- English: the flow, with screenshots");
  if (W.shots) W.fs.mkdirSync(W.shots, { recursive: true });
  W.setShooting(!pseudo);
  const world = await W.startWorld();
  const { port, base } = world;
  const browser = await W.launch();
  const ctx = await W.newContext(browser, pseudo);
  const page = await ctx.newPage();
  W.watch(page, "ui");
  const data = await W.collectData(page);
  for (const typed of ["Line 2", "Press1", "Valve", "Valve2", "Pos", "zzz", "127.0.0.1", "192.0.2.50", "ab_logix", "modbus_tcp"]) data.add(typed);   // what this test types is data, not a string of the page
  const translated = W.translator(page, data, pseudo);
  await W.login(page, base);

  const step = async () => { await page.waitForTimeout(150); return (await page.locator("#ws-wzdlg .wz-step.on .wz-n").innerText()).trim(); };
  const next = async () => { await page.click("button[name=wiz-next]"); await page.waitForTimeout(100); };
  const channels = async () => ((await http(port, "GET", "/api/v1/channels", ADMIN)).json.channels || []).map((c) => c.name);

  // ================================================================ New Channel (UI-04)
  await page.goto(base + "/ui/#/tree");
  await page.waitForSelector("#view-tree .tb-btn:not([disabled])");
  await page.locator("#view-tree .tb-btn").nth(0).click();
  await page.waitForSelector("#ws-wzdlg");
  check((await page.locator("#ws-wzdlg .wz-step").count()) === 8, "the channel wizard has eight pages (channel, identification, driver, communications, timing, test, tags, summary)");
  await translated("#ws-wzdlg", "wizard, channel page");
  await shot(page, "20-wizard-channel");
  await next();
  await page.waitForSelector("#ws-wzdlg .error.small:visible");
  check((await step()) === "1", "an empty channel name keeps the page and says why");
  await page.fill("input[name=wiz-channel-name]", "Line 2");
  await next();
  check((await step()) === "2", "Next goes to the identification page");
  await page.fill("input[name=wiz-device-name]", "Press1");
  await translated("#ws-wzdlg", "wizard, identification page");
  await shot(page, "21-wizard-identification");
  await next();
  check((await step()) === "3", "Next goes to the driver page");
  await page.click("button[name=wiz-driver-ab_logix]");
  await translated("#ws-wzdlg", "wizard, driver page");
  await shot(page, "22-wizard-driver");
  await next();
  check((await page.inputValue("input[name=wiz-port]")) === "44818", "choosing ab_logix filled its usual port");
  await next();
  await page.waitForSelector("#ws-wzdlg .error.small:visible");
  check((await step()) === "4", "no host: the communications page stays and says why");
  await page.fill("input[name=wiz-host]", "127.0.0.1");
  await page.fill("input[name=wiz-port]", String(world.logixPort));
  await translated("#ws-wzdlg", "wizard, communications page");
  await shot(page, "23-wizard-communications");
  await next();
  await page.fill("input[name=wiz-scan]", "abc");
  await next();
  await page.waitForSelector("#ws-wzdlg .error.small:visible");
  check((await step()) === "5", "a scan rate that is not a number keeps the timing page");
  await page.fill("input[name=wiz-scan]", "500");
  await translated("#ws-wzdlg", "wizard, timing page");
  await shot(page, "24-wizard-timing");
  await next();
  check((await step()) === "6", "the test page");
  await page.click("button[name=wiz-test]");
  await waitFor(async () => /\S/.test(await page.locator("#ws-wzdlg .wz-test").innerText()) && !/\.\.\.|…/.test(await page.locator("#ws-wzdlg .wz-test").innerText()), "the connection test to answer", 20000);
  await translated("#ws-wzdlg", "wizard, test page");
  await shot(page, "25-wizard-test");
  await next();

  // ---- tags: browse the device as typed (it is not saved) and take some of its tags
  check((await step()) === "7", "the tags page");
  await page.click("button[name=wiz-browse]");
  await page.waitForSelector("#ws-brdlg .br-row");
  await page.click('#ws-brdlg .br-row[data-id="Program:Main"] .br-chev');
  await page.waitForSelector('#ws-brdlg .br-row[data-id="Program:Main.Count"]');
  await page.click('#ws-brdlg .br-row[data-id="Program:Main"] .br-chk');
  await page.click('#ws-brdlg .br-row[data-id="Flow"] .br-chk');
  await translated("#ws-brdlg", "browse dialog opened by the wizard");
  await shot(page, "26-wizard-browse");
  await page.click("button[name=browse-add]");
  await page.waitForSelector("#ws-brdlg", { state: "hidden" });
  const lines = (await page.inputValue("textarea[name=wiz-tags]")).trim().split("\n");
  check(lines.length === 4 && lines.some((l) => l.startsWith("Main.Count, Program:Main.Count, int32")), "the ticked tags are in the wizard's list: " + lines.join(" | "));
  check((await channels()).indexOf("Line 2") === -1, "the browse of an unsaved device wrote nothing");
  await translated("#ws-wzdlg", "wizard, tags page");
  await shot(page, "27-wizard-tags");
  await next();

  // ---- summary, Back keeps what was typed, nothing is written before Finish
  check((await step()) === "8", "the summary");
  const summary = await page.locator("#wiz-summary").innerText();
  check(summary.includes("Line 2") && summary.includes("Press1") && summary.includes("ab_logix") && summary.includes("127.0.0.1"), "the summary names the channel, device, driver and address");
  await translated("#ws-wzdlg", "wizard, summary page");
  await shot(page, "28-wizard-summary");
  check((await channels()).indexOf("Line 2") === -1, "nothing is written before Finish");
  await page.click("button[name=wiz-back]");
  check((await page.inputValue("textarea[name=wiz-tags]")).trim().split("\n").length === 4, "Back keeps the tag list");
  await page.click("button[name=wiz-back]");
  await page.click("button[name=wiz-back]");
  check((await page.inputValue("input[name=wiz-scan]")) === "500", "Back keeps the scan rate");
  for (let i = 0; i < 3; i += 1) await next();
  await page.click("button[name=wiz-finish]");
  await page.waitForSelector("#ws-wzdlg", { state: "hidden" });
  check((await channels()).indexOf("Line 2") !== -1, "Finish created the channel");
  const dev = (await http(port, "GET", "/api/v1/devices/Line 2/Press1", ADMIN)).json.device;
  check(dev.driver === "ab_logix" && dev.scan_ms === 500 && dev.tags.length === 4, "with its device, scan rate and four tags");
  check(W.fs.readFileSync(W.path.join(world.tmp, "main", "audit.jsonl"), "utf8").includes("channel.create"), "in one audited change");
  await page.waitForSelector("#view-tree .ws-pane-title");

  // ================================================================ New Device (UI-05), with the engine's own refusals
  await page.goto(base + "/ui/#/tree/ch/Plant");
  await page.waitForSelector("#view-tree .tb-btn:not([disabled])");
  const newDevice = async (name, tags, devicePort) => {
    await page.goto(base + "/ui/#/tree/ch/Plant");
    await page.waitForSelector("#view-tree .tb-btn:not([disabled])");
    await page.locator("#view-tree .tb-btn").nth(1).click();
    await page.waitForSelector("#ws-wzdlg");
    check((await page.locator("#ws-wzdlg .wz-step").count()) === 7, "the device wizard has seven pages (no channel page)");
    await page.fill("input[name=wiz-device-name]", name);
    await next();                                                  // driver: modbus_tcp stays
    await next();
    await page.fill("input[name=wiz-host]", "192.0.2.50");
    if (devicePort !== undefined) await page.fill("input[name=wiz-port]", devicePort);
    await next(); await next(); await next();                      // timing, test
    await page.fill("textarea[name=wiz-tags]", tags);
    await next();
  };
  await newDevice("Valve", "Pos, zzz, int16");
  await page.click("button[name=wiz-finish]");
  await page.waitForSelector("#ws-wzdlg .wz-step.bad");
  check((await step()) === "6", "the engine's refusal of a tag is shown at the Tags page");
  const tagError = await page.locator("#ws-wzdlg .wz-page .error.small:visible").first().innerText();
  check(/Pos/.test(tagError) && tagError.length > 12, "with the driver's reason: " + tagError);
  await translated("#ws-wzdlg", "wizard, refused tags");
  await shot(page, "29-wizard-engine-error-tags");
  check((await http(port, "GET", "/api/v1/devices/Plant/Valve", ADMIN)).status === 404, "and nothing was stored");
  await page.fill("textarea[name=wiz-tags]", "Pos, 400001, int16");
  await next();
  await page.click("button[name=wiz-finish]");
  await page.waitForSelector("#ws-wzdlg", { state: "hidden" });
  check((await http(port, "GET", "/api/v1/devices/Plant/Valve", ADMIN)).status === 200, "the corrected device was created");

  await newDevice("Valve2", "_Pos, 400001, int16");               // names that start with '_' are for system tags: a rule of the project
  await page.click("button[name=wiz-finish]");
  await page.waitForSelector("#ws-wzdlg .wz-step.bad");
  check((await step()) === "6", "a tag name the project does not allow is shown at the Tags page");
  const nameError = await page.locator("#ws-wzdlg .wz-page .error.small:visible").first().innerText();
  check(/^Plant\/Valve2: tag name '_Pos' has a segment starting with '_'/.test(nameError), "with the engine's reason and without the file it is about: " + nameError);
  await page.click("button[name=wiz-cancel]");
  await page.waitForSelector("#ws-wzdlg", { state: "hidden" });

  await newDevice("Valve2", "", "0");                             // a Modbus TCP device cannot connect to port 0
  await page.click("button[name=wiz-finish]");
  await page.waitForSelector("#ws-wzdlg .wz-step.bad");
  check((await step()) === "3", "a port the driver cannot use is shown at the Communications page");
  const portError = await page.locator("#ws-wzdlg .wz-page .error.small:visible").first().innerText();
  check(/port/.test(portError), "with the engine's reason: " + portError);
  await translated("#ws-wzdlg", "wizard, refused port");
  await shot(page, "31-wizard-engine-error-port");
  check((await http(port, "GET", "/api/v1/devices/Plant/Valve2", ADMIN)).status === 404, "and nothing was stored");
  await page.click("button[name=wiz-cancel]");
  await page.waitForSelector("#ws-wzdlg", { state: "hidden" });

  await newDevice("Valve", "");
  await page.click("button[name=wiz-finish]");
  await page.waitForSelector("#ws-wzdlg .wz-step.bad");
  check((await step()) === "1", "a name that exists is shown at the Identification page");
  check(/already exists/.test(await page.locator("#ws-wzdlg .wz-page .error.small:visible").first().innerText()), "with the engine's words");
  await translated("#ws-wzdlg", "wizard, name exists");
  await shot(page, "30-wizard-engine-error-name");
  await page.click("button[name=wiz-cancel]");
  await page.waitForSelector("#ws-wzdlg", { state: "hidden" });

  // ================================================================ another page and back
  await page.goto(base + "/ui/#/dashboard");
  await page.waitForSelector("#view-dashboard");
  await page.goto(base + "/ui/#/tree");
  await page.waitForSelector("#view-tree .tb-btn:not([disabled])");
  await page.locator("#view-tree .tb-btn").nth(0).click();
  await page.fill("input[name=wiz-channel-name]", "Line 3");
  await next();
  await page.fill("input[name=wiz-device-name]", "Press1");
  await next();
  await page.waitForSelector("button[name=wiz-driver-ab_logix]");
  check((await page.locator("#ws-wzdlg button[name^=wiz-driver-]").count()) > 5, "the wizard lists the drivers when somebody comes back from another page");

  await browser.close();
  check(problems.length === 0, "no console error, no CSP violation" + (problems.length ? ": " + problems.join(" | ") : ""));
  W.stopWorld();
}

async function main() { await scenario(false); await scenario(true); }

main().then(() => { console.log("done"); W.cleanup(0); }, (e) => { console.error(e); W.dump(); W.cleanup(1); });
