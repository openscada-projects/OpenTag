// Browser test of what the web UI does in a window of the desktop app (D-735), against a real engine without devices:
//   NODE_PATH=<dir with playwright> node tests/ui/desktop_window.js <opentag-engine binary> [screenshot-dir]
// The app sets `window.opentagDesktop`, opens the windows that the page asks for itself (so `window.open` gives nothing back), and
// says with the event `opentag-saved` where it put a file. The Quick Client in a new window leaves the page where it is in the app,
// and is shown in the same window by a browser that blocks pop-ups. Links to files of the engine open beside the page. The panel
// of the writes asks nothing while its page is hidden.
// The script of the app (desktop/core/src/page.js) signs the person in: with each session once, not over one that they made
// themselves, and with the next one when the window is opened again. The windows of the engine that comes with the app are signed in
// as `desktop` and stay so when it is started again (RFC 0005 section 9). Fails on any assertion, console error or CSP violation.
"use strict";
// live_world.js reads <engine> <simulator> [shots]; this test needs no simulator
process.argv.splice(3, 0, "unused");
const w = require("./live_world.js");
const { fs, path, check, shot, watch, waitFor, http, ADMIN, problems } = w;
const engine = path.resolve(process.argv[2]);

// `window.open` that opens nothing, and notes what it was asked for
const noWindows = () => { window.asked = []; window.open = (url) => { window.asked.push(url); return null; }; };
// a page that the test can hide
const hideable = () => {
  let hidden = false;
  Object.defineProperty(document, "hidden", { get: () => hidden });
  window.hide = (yes) => { hidden = yes; document.dispatchEvent(new Event("visibilitychange")); };
};

// What the app runs in a window: before the page, or when the window is there already and is opened again.
const signIn = fs.readFileSync(path.join(__dirname, "../../desktop/core/src/page.js"), "utf8").trimEnd();
const script = (address, session, isThere) => `${signIn}(${JSON.stringify(address)}, ${JSON.stringify(session)}, ${isThere});`;
const PASSWORD = "a password for the test";

const kept = (page) => page.evaluate(() => sessionStorage.getItem("opentag.session"));

async function newWindowOfQuickClient(page, words) {
  await page.locator("button[role=menuitem]", { hasText: new RegExp(`^${words["ws.menu_tools"]}$`) }).click();
  await page.locator("button[role=menuitem]", { hasText: words["ws.quick_window"] }).click();
}

// A session of an account, as the app gets one.
async function session(base, name) {
  const answer = await fetch(base + "/api/v1/login", {
    method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name, password: PASSWORD }) });
  check(answer.status === 200, `the app signs in as ${name}`);
  return (await answer.json()).session;
}
const end = (base, session) => fetch(base + "/api/v1/logout", { method: "POST", headers: { "X-OpenTag-Session": session } });

// The windows of a saved engine: which session is in them, and when.
async function savedEngine(browser, port, base) {
  for (const name of ["olga", "vera2"]) {
    const account = { name, role: "operator", password: PASSWORD, change_password: false };
    check((await http(port, "POST", "/api/v1/users", ADMIN, account)).status === 201, `there is an account ${name}`);
  }
  const first = await session(base, "olga");
  const app = await w.newContext(browser, false);
  await app.addInitScript({ content: script(base, first, false) });
  const page = await app.newPage();
  watch(page, "saved engine");
  const signedIn = (name) => page.locator("#who-button", { hasText: name }).waitFor();
  await page.goto(base + "/ui/#/tree");
  await signedIn("olga");
  check(await kept(page) === first, "the window opens signed in");

  await end(base, first);
  await page.locator("#again").waitFor();
  check(true, "the page asks for the password when the session has ended");
  await shot(page, "desktop-session-ended");
  const second = await session(base, "olga");
  await page.evaluate(script(base, second, true));
  await page.locator("#again").waitFor({ state: "hidden" });
  check(await kept(page) === second && page.url().endsWith("#/tree"), "the app opens it again with another session, and the page goes on");

  await end(base, second);
  await page.locator("#again").waitFor();
  for (let i = 0; i < 2; i++) {
    await page.reload();
    await page.locator("#view-login").waitFor();
    check(![first, second].includes(await kept(page)), "a session that has ended does not come back with the page");
  }
  await page.evaluate(script(base, null, true));
  await page.evaluate(script("http://192.0.2.10:8080", "f".repeat(64), true));
  check(!await kept(page) && await page.isVisible("#view-login"), "no session, or one for another address, changes nothing");
  await page.evaluate(script(base, await session(base, "olga"), true));
  await signedIn("olga");
  check(true, "the login page gives way when the app opens the window again");

  // somebody else signs in in this window
  const own = await session(base, "vera2");
  await page.evaluate((s) => sessionStorage.setItem("opentag.session", s), own);
  await page.reload();
  await signedIn("vera2");
  await page.evaluate(script(base, await session(base, "olga"), true));
  check(await kept(page) === own, "a session that the person has made in the window stays");
}

// The windows of the engine that comes with the app.
async function bundledEngine(browser, dir) {
  const secret = "5e".repeat(32), log = path.join(dir, "app.log");
  const start = async (port) => {
    const args = ["run", "--child", "--config", path.join(dir, "bundled"), "--log-file", log, "--api-port", String(port)];
    const env = Object.assign({}, process.env, { OPENTAG_APP_SECRET: secret });
    const child = w.spawnLogged(engine, args, { cwd: dir, env, stdio: ["pipe", "pipe", "pipe"] }, "bundled");
    child.port = (await waitFor(() => /"port":(\d+)/.exec(child.out), "the engine of the app"))[1];
    return child;
  };
  fs.mkdirSync(path.join(dir, "bundled"));
  fs.writeFileSync(path.join(dir, "bundled/project.json"), JSON.stringify({ version: 2, revision: 1, name: "bundled", channels: [] }));
  fs.writeFileSync(path.join(dir, "bundled/node.yaml"),
    `instance: ui-bundled\nmqtt: {host: 127.0.0.1, port: 1, client_id: ui-bundled}\nsaf: {path: ${dir}/bundled.sqlite}\napi: {audit_log: ${dir}/bundled.jsonl}\n`);
  const first = await start(0);
  const base = `http://127.0.0.1:${first.port}`;
  const app = await w.newContext(browser, false);
  await app.addInitScript({ content: script(base, secret, false) });
  const page = await app.newPage();
  watch(page, "bundled engine");
  await page.goto(base + "/ui/#/tree");
  await page.locator("#who-text", { hasText: "desktop" }).waitFor();
  check(!await page.isVisible("#view-login") && !await page.isVisible("#view-setup"), "the engine of the app asks nobody for a password");
  await shot(page, "desktop-bundled");

  first.stdin.end(); // that is how the app stops it
  await new Promise((resolve) => (first.exitCode === null ? first.once("exit", resolve) : resolve()));
  await start(first.port);
  await page.waitForResponse((r) => r.request().headers()["x-opentag-session"] === secret && r.status() === 200);
  check(await kept(page) === secret && !await page.isVisible("#again"), "its window is still signed in when the engine was started again");
}

async function main() {
  const words = JSON.parse(fs.readFileSync(path.join(__dirname, "../../engine/ui/i18n/en.json"), "utf8"));
  const port = await w.freePort(), dir = w.makeTmp();
  w.startEngine("desktop", w.nodeConfig("desktop", port, []));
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

    await savedEngine(browser, port, base);
    await bundledEngine(browser, dir);

    check(problems.length === 0, "no console errors, page errors or CSP violations: " + problems.join("; "));
  } finally {
    await browser.close();
  }
}

main().then(() => w.cleanup(0)).catch((e) => { console.error(e); w.dump(); console.error(problems.join("\n")); w.cleanup(1); });
