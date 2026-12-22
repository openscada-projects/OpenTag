// Browser test of what the web UI does in a window of the desktop app (D-735), against a real engine without devices:
//   NODE_PATH=<dir with playwright> node tests/ui/desktop_window.js <opentag-engine binary> [screenshot-dir]
// The app sets `window.opentagDesktop`, opens the windows that the page asks for itself (so `window.open` gives nothing back), and
// says with the event `opentag-saved` where it put a file. The Quick Client in a new window leaves the page where it is in the app,
// and is shown in the same window by a browser that blocks pop-ups. Links to files of the engine open beside the page. The panel
// of the writes asks nothing while its page is hidden. Fails on any assertion, console error or CSP violation.
"use strict";
// live_world.js reads <engine> <simulator> [shots]; this test needs no simulator
process.argv.splice(3, 0, "unused");
const w = require("./live_world.js");
const { fs, os, path, check, shot, watch, waitFor, http, ADMIN, problems } = w;
const engine = path.resolve(process.argv[2]);

// `window.open` that opens nothing, and notes what it was asked for
const noWindows = () => { window.asked = []; window.open = (url) => { window.asked.push(url); return null; }; };
// a page that the test can hide
const hideable = () => {
  let hidden = false;
  Object.defineProperty(document, "hidden", { get: () => hidden });
  window.hide = (yes) => { hidden = yes; document.dispatchEvent(new Event("visibilitychange")); };
};

async function newWindowOfQuickClient(page, words) {
  await page.locator("button[role=menuitem]", { hasText: new RegExp(`^${words["ws.menu_tools"]}$`) }).click();
  await page.locator("button[role=menuitem]", { hasText: words["ws.quick_window"] }).click();
}

async function main() {
  const words = JSON.parse(fs.readFileSync(path.join(__dirname, "../../engine/ui/i18n/en.json"), "utf8"));
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "opentag-ui-desktop-"));
  fs.mkdirSync(path.join(dir, "cfg"));
  fs.writeFileSync(path.join(dir, "cfg/project.json"), JSON.stringify({ version: 2, revision: 1, name: "desktop-ui", channels: [] }));
  const port = await w.freePort();
  fs.writeFileSync(path.join(dir, "cfg/node.yaml"),
    `instance: ui-desktop\nmqtt: {host: 127.0.0.1, port: 1, client_id: ui-desktop}\nsaf: {path: ${dir}/saf.sqlite}\napi:\n  bind: 127.0.0.1\n  port: ${port}\n  tokens:\n    - {name: ada, role: admin, token_env: UI_ADMIN}\n`);
  w.spawnLogged(engine, ["run", "--config", path.join(dir, "cfg")], { cwd: dir, env: Object.assign({}, process.env, { UI_ADMIN: ADMIN }) }, "engine");
  const base = `http://127.0.0.1:${port}`;
  await waitFor(async () => (await http(port, "GET", "/health")).status === 200, "the engine");

  const browser = await w.launch();
  try {
    w.setShooting(true);
    // ---- in the desktop app
    const app = await w.newContext(browser, false);
    await app.addInitScript(() => { window.opentagDesktop = true; });
    await app.addInitScript(noWindows);
    await app.addInitScript(hideable);
    const page = await app.newPage();
    watch(page, "en");
    await w.login(page, base);
    await page.goto(base + "/ui/#/tree");
    await newWindowOfQuickClient(page, words);
    check((await page.evaluate(() => window.asked)).join() === "/ui/#/quick", "the app is asked for a window with the Quick Client");
    check((await page.evaluate(() => location.hash)) === "#/tree", "the page stays where it is");

    const saved = (detail) => page.evaluate((d) => document.dispatchEvent(new CustomEvent("opentag-saved", { detail: d })), detail);
    await saved("/home/ada/Downloads/opentag-config-7.json");
    await page.locator("#flash", { hasText: "Saved as /home/ada/Downloads/opentag-config-7.json" }).waitFor();
    await shot(page, "desktop-saved");
    await saved(null);
    await page.locator("#flash .flash-error", { hasText: words["shell.not_saved"] }).waitFor();
    check(true, "the page says where a file is, or that it could not be saved");

    const licence = page.locator('footer a[href="vendor/alpine-LICENSE.md"]');
    check((await licence.getAttribute("target")) === "_blank", "a file of the engine opens beside the page");

    // ---- a hidden page asks nothing: the panel of the writes has the shortest period of what is open here
    let asked = 0;
    page.on("request", (r) => { if (r.url().includes("/api/v1/writes")) asked += 1; });
    await page.locator("button[role=menuitem]", { hasText: new RegExp(`^${words["ws.menu_tools"]}$`) }).click();
    await page.locator("button[role=menuitem]", { hasText: words["writes.menu_panel"] }).click();
    await page.waitForSelector("#ws-wpdlg");
    await waitFor(async () => asked >= 2, "the panel to ask again", 15000);
    await page.evaluate(() => window.hide(true));
    asked = 0;
    await page.waitForTimeout(7000);
    check(asked === 0, "the panel of the writes asks nothing while the page is hidden");
    await page.evaluate(() => window.hide(false));
    await waitFor(async () => asked >= 1, "the panel to ask when the page is back", 15000);
    check(true, "and asks again when it is back");

    // ---- in a browser that blocks pop-ups
    const blocked = await w.newContext(browser, false);
    await blocked.addInitScript(noWindows);
    const other = await blocked.newPage();
    watch(other, "en");
    await w.login(other, base);
    await other.goto(base + "/ui/#/tree");
    await newWindowOfQuickClient(other, words);
    await other.waitForFunction(() => location.hash === "#/quick");
    check(true, "a browser that blocks pop-ups shows the Quick Client in the same window");

    check(problems.length === 0, "no console errors, page errors or CSP violations: " + problems.join("; "));
  } finally {
    await browser.close();
  }
}

main().then(() => w.cleanup(0)).catch((e) => { console.error(e); w.dump(); console.error(problems.join("\n")); w.cleanup(1); });
