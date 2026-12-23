// Browser test of the desktop app's launcher (desktop/launcher/), without the app and without an engine: the test plays Tauri's
// part, three commands and one event, with the state of docs/desktop.md.
//   NODE_PATH=<dir with playwright> node tests/ui/launcher.js <opentag-engine binary, not used> [screenshot-dir]
// The page is served with the Content-Security-Policy of the app. The bundled engine and the saved ones are drawn with a shape and
// words for how they are; each button asks for its action; an engine is added, edited (a stored password stays unless it is replaced)
// and deleted after a question; a refusal stays in the dialog; a list that is drawn again keeps the focus; engines are asked how
// they are only while the page is visible; text from outside is text. Fails on any assertion, console error or CSP violation.
"use strict";
let playwright;
try { playwright = require("playwright"); } catch (e) { playwright = require("playwright-core"); }
const { chromium } = playwright;
const fs = require("fs");
const path = require("path");

const shots = process.argv[3];
const root = path.join(__dirname, "../..");
const conf = JSON.parse(fs.readFileSync(path.join(root, "desktop/src-tauri/tauri.conf.json"), "utf8"));
const files = Object.fromEntries(conf.build.frontendDist.map((f) => [path.basename(f), path.join(root, "desktop/src-tauri", f)]));
const TYPES = { ".html": "text/html", ".css": "text/css", ".js": "text/javascript" };
const problems = [];

function check(cond, what) {
  if (!cond) throw new Error("check failed: " + what);
  console.log("ok   " + what);
}

const node = (id, name, health, text, more) => Object.assign(
  { id, name, health, text, address: "http://192.0.2.10:8080", user: "anna", has_password: true, cleartext: true }, more);

const STATE = {
  version: "1.2.3", tray: true, problem: null, notices: ["The settings could not be read: <b>x</b>"],
  engine: { phase: "stopped", text: "Stopped", address: null, log_end: null, config: "/home/op/config", log: "/home/op/engine.log" },
  nodes: [node("a", "Plant A", "fine", "Running"),
          node("b", "<img src=x onerror=alert(1)>", "down", "Does not answer", { user: "", has_password: false, cleartext: false })],
  settings: { keep_in_tray: false, start_engine_on_launch: false, open_last_on_launch: true, start_at_login: false,
              last: { id: "a", name: "Plant A" } },
};

// Runs in the page before its scripts: what the shell does, with a list of what it was asked for.
function fakeTauri(state) {
  const fake = { state, asked: [], refuse: null, hold: null, listeners: [] };
  window.fake = fake;
  fake.tell = () => fake.listeners.forEach((f) => f({ payload: structuredClone(fake.state) }));
  window.__TAURI__ = {
    core: {
      invoke: async (command, args) => {
        if (command === "state") return structuredClone(fake.state);
        fake.asked.push([command, args.action || args.id]);
        if (fake.hold) await fake.hold;
        if (fake.refuse) throw fake.refuse;
        return null;
      },
    },
    event: { listen: async (name, f) => { if (name === "state") fake.listeners.push(f); return () => {}; } },
  };
}

(async () => {
  const browser = await chromium.launch(process.env.PW_CHANNEL ? { channel: process.env.PW_CHANNEL } : {});
  const page = await browser.newPage({ viewport: { width: 960, height: 680 } });
  await page.clock.install();
  page.on("console", (m) => { if (m.type() === "error") problems.push(m.text()); });
  page.on("pageerror", (e) => problems.push(String(e)));
  await page.route("**/*", (route) => {
    const file = files[path.basename(new URL(route.request().url()).pathname)];
    if (!file) { problems.push("asked for " + route.request().url()); return route.abort(); }
    route.fulfill({ body: fs.readFileSync(file), contentType: TYPES[path.extname(file)],
                    headers: { "Content-Security-Policy": conf.app.security.csp } });
  });
  const asked = async () => page.evaluate(() => window.fake.asked.splice(0));
  const change = (how) => page.evaluate(`(function (s) { ${how}; window.fake.tell(); }(window.fake.state))`);
  const shot = async (name) => { if (shots) await page.screenshot({ path: path.join(shots, name + ".png") }); };
  const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);

  try {
    await page.addInitScript(fakeTauri, STATE);
    await page.goto("http://tauri.localhost/index.html");
    await page.waitForSelector("#nodes li");

    // drawing
    check(await page.textContent("#foot") === "opentag desktop 1.2.3", "the version");
    check((await page.textContent("#notices")).includes("<b>x</b>"), "a notice is text, not markup");
    check(await page.locator("#nodes li").count() === 2 && await page.locator("#nodes img").count() === 0, "a name is text, not markup");
    const first = page.locator("#nodes li").nth(0), second = page.locator("#nodes li").nth(1);
    check((await first.textContent()).includes("Running") && await first.getAttribute("class") === "card fine", "how an engine is");
    check(await first.locator(".cleartext").isVisible() && !await second.locator(".cleartext").isVisible(), "a password that travels in the clear");
    check((await first.locator(".cleartext").textContent()).includes("Passwords cross the network in the clear"), "and it is said so");
    const address = (item) => item.locator(".address").textContent();
    check(await address(first) === "http://192.0.2.10:8080 · anna · password in the keychain", "who signs in, and where the password is");
    check(await address(second) === "http://192.0.2.10:8080", "nobody: the person signs in in the window");
    const shape = (item) => item.locator(".mark").evaluate((m) => getComputedStyle(m).clipPath + getComputedStyle(m).borderRadius);
    check(await shape(first) !== await shape(second), "fine and down differ in shape, not only in colour");
    check(await page.textContent("#open-last") === "Open Plant A", "the last one is a click away");
    check(same(await asked(), [["act", { do: "check", id: null }]]), "the engines are asked how they are, once");
    await shot("launcher");

    // the bundled engine
    check(await page.isDisabled("#engine-stop") && await page.isEnabled("#engine-start"), "a stopped engine can be started");
    await page.click("#engine-start");
    check(same(await asked(), [["act", { do: "start_engine" }]]), "Start asks for the start");
    await change("s.engine.phase = 'running'; s.engine.text = 'Running: version 1.1.0 on http://127.0.0.1:8081'");
    check(await page.isEnabled("#engine-stop") && await page.isDisabled("#engine-start"), "a running engine can be stopped");
    await page.click("#engine-stop");
    check(same(await asked(), [["act", { do: "stop_engine" }]]), "Stop asks for the stop");
    await change("s.engine.phase = 'failed'; s.engine.text = 'It does not start'; s.engine.log_end = 'line 1\\nline 2'");
    check(await page.isVisible("#engine-log-end") && await page.isEnabled("#engine-start"), "a failed engine shows the end of its log");
    await shot("failed");

    // opening waits with its button and says what is wrong
    await page.evaluate(() => { window.fake.hold = new Promise((r) => { window.fake.release = r; }); });
    await page.click("#engine-open");
    check(await page.isDisabled("#engine-open"), "Open waits for an engine that starts");
    await page.evaluate(() => { window.fake.hold = null; window.fake.refuse = "The port is taken."; window.fake.release(); });
    await page.waitForSelector("#problem:not([hidden])");
    check(await page.textContent("#problem") === "The port is taken." && await page.isEnabled("#engine-open"), "why it cannot be opened");
    await page.evaluate(() => { window.fake.refuse = null; });
    await first.locator(".open").click();
    check(same(await asked(), [["open", "bundled"], ["open", "a"]]) && !await page.isVisible("#problem"), "another attempt clears the problem");

    // the editor
    await page.evaluate(() => { window.fake.refuse = "No answer."; });
    await first.locator(".open").click();
    await page.waitForSelector("#problem:not([hidden])");
    await page.evaluate(() => { window.fake.refuse = null; });
    await asked();
    await page.click("#add");
    check(!await page.isVisible("#problem"), "what is about to be corrected is no longer complained about");
    await page.fill("[name=name]", "Plant C");
    await page.fill("[name=base_url]", "https://203.0.113.7");
    await page.fill("[name=user]", "olga");
    await page.fill("[name=password]", " a secret ");
    await page.evaluate(() => { window.fake.refuse = "There is one with this name."; });
    await page.click("#form [type=submit]");
    await page.waitForSelector("#form-problem:not([hidden])");
    check(await page.isVisible("#editor") && await page.inputValue("[name=password]") === " a secret ", "a refusal keeps the dialog and what was typed");
    await shot("editor");
    await asked();
    await page.evaluate((c) => { window.fake.refuse = null; window.fake.state.nodes.push(c); }, node("c", "Plant C", "unknown", ""));
    await page.click("#form [type=submit]");
    await page.waitForFunction(() => window.fake.asked.length === 2);
    const filled = { name: "Plant C", base_url: "https://203.0.113.7", user: "olga", password: " a secret " };
    const save = { do: "save", node: Object.assign({ id: null, clear_password: false }, filled) };
    check(same(await asked(), [["act", save], ["act", { do: "check", id: "c" }]]), "a new engine is saved and asked how it is");
    check(!await page.isVisible("#editor") && await page.inputValue("[name=password]") === "", "the password does not stay in the page");
    await first.locator(".edit").click();
    check(await page.inputValue("[name=name]") === "Plant A" && await page.inputValue("[name=user]") === "anna", "what is known is filled in");
    const hint = await page.getAttribute("[name=password]", "placeholder");
    check(await page.inputValue("[name=password]") === "" && hint.includes("keep the stored one"), "the stored password is not shown");
    await page.check("[name=clear_password]");
    await page.click("#form [type=submit]");
    await page.waitForFunction(() => window.fake.asked.length === 2);
    const kept = { name: "Plant A", base_url: "http://192.0.2.10:8080", user: "anna", password: "" };
    const removed = { do: "save", node: Object.assign({ id: "a", clear_password: true }, kept) };
    check(same(await asked(), [["act", removed], ["act", { do: "check", id: "a" }]]), "a stored password is removed when that is asked for");
    await first.locator(".edit").click();
    check(!await page.isChecked("[name=clear_password]"), "that is asked for each time");
    await page.click("#cancel");
    await second.locator(".edit").click();
    check(!await page.isVisible("#clear"), "there is no password to remove");
    await page.keyboard.press("Escape");

    // deleting asks first
    let question = "";
    page.once("dialog", (d) => { question = d.message(); d.dismiss(); });
    await first.locator(".delete").click();
    check(same(await asked(), []) && question === "Delete Plant A and its password?", "no is no");
    page.once("dialog", (d) => d.accept());
    await first.locator(".delete").click();
    check(same(await asked(), [["act", { do: "delete", id: "a" }]]), "yes deletes it");

    // drawn again
    await second.locator(".edit").focus();
    await change("s.nodes.shift(); s.nodes[0].text = 'Answers'");
    check(await page.evaluate(() => document.activeElement.matches("li[data-id=b] .edit")), "the focus stays where it was");
    check(await page.locator("#nodes li").count() === 2, "a deleted engine is gone");

    // preferences
    await page.click("main > details > summary");
    check(await page.isChecked("#open_last_on_launch") && !await page.isChecked("#keep_in_tray"), "the switches are drawn");
    await page.click("#keep_in_tray");
    await page.click("#start_at_login");
    check(same(await asked(), [["act", { do: "set", switches: { keep_in_tray: true } }], ["act", { do: "start_at_login", wanted: true }]]), "each switch asks for itself alone");
    await change("s.tray = false; s.settings.start_at_login = null");
    check(await page.isDisabled("#keep_in_tray") && await page.isVisible("#no-tray") && await page.isDisabled("#start_at_login"), "what this desktop cannot do is off");

    // asking goes on only while somebody looks
    await page.clock.runFor(10000);
    check(same(await asked(), [["act", { do: "check", id: null }]]), "asked again after ten seconds");
    await page.evaluate(() => Object.defineProperty(document, "hidden", { value: true, configurable: true }));
    await page.clock.runFor(60000);
    check(same(await asked(), []), "a hidden page asks nobody");

    // an app without an engine of its own, on a narrow window
    await change("s.engine = null; s.nodes = []; s.settings.last = null");
    check(!await page.isVisible("#engine") && await page.isVisible("#empty") && !await page.isVisible("#open-last"), "nothing yet: it says what to do");
    await page.setViewportSize({ width: 360, height: 480 });
    check(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "360 pixels are wide enough");
    await page.emulateMedia({ colorScheme: "dark" });
    await shot("narrow-dark");
    check(problems.length === 0, "no console error and no CSP violation" + (problems.length ? ": " + problems.join(" | ") : ""));
  } finally {
    await browser.close();
  }
})().catch((e) => { console.error(e.stack || String(e)); if (problems.length) console.error(problems.join("\n")); process.exit(1); });
