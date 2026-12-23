// Browser test of the user accounts of a node (RFC 0005), against real engines with a simulator device and accounts of their own:
//   PW_CHANNEL=chrome NODE_PATH=<dir with playwright-core> node tests/ui/users.js <opentag-engine binary> [screenshot-dir]
// A password that somebody else chose, one's own password and signing out from the menu at the name, the page Users with its dialogs,
// what it does not offer and why, for an admin, a viewer and the desktop app, and all of it on a phone. In English and in the pseudo
// language; signing in is in signing_in.js. Fails on any assertion, console error or Content-Security-Policy violation. Everybody and
// every password is invented.
"use strict";
// live_world.js reads <engine> <simulator> [shots]; this test needs no simulator
process.argv.splice(3, 0, "unused");
const w = require("./live_world.js");
const { fs, path, check, shot, waitFor, http, person, PASSWORD, ADMIN, VIEWER, problems } = w;
const { NEW_PASSWORD, words, shows, visible, hidden, session, keyboardAt, fill, node, visitor, readable, fits, expecting } = require("./accounts_world.js");

// ---------------------------------------------------------------------------------------------- one's own account
async function ownAccount(browser, pseudo, n) {
  // ---- a password that somebody else chose: before anything else
  const nina = await visitor(browser, pseudo, "nina");
  await nina.goto(n.base + "/ui/#/quick");
  await w.signIn(nina, person("nina"));
  await visible(nina, "#own-password");
  check(!(await nina.isVisible(".nav")) && (await nina.locator("main section").count()) === 0, "nothing else is shown before a password of one's own");
  check(!(await nina.isVisible("#own-password input[name=current]")), "it does not ask again for what was just typed");
  await nina.keyboard.press("Escape");
  await nina.reload();
  await shows(nina, "#own-password", "password.why_forced");
  await visible(nina, "#own-password input[name=current]");
  check(!(await nina.isVisible("#own-password .close")), "there is no way around it, also not by loading the page again");
  await fill(nina, "#own-password", { current: PASSWORD, "new-password": PASSWORD, "new-password-again": PASSWORD });
  await nina.click("#own-password button[type=submit]");
  await shows(nina, "#own-new-error", "password.is_current");
  await readable(nina, "#own-password", "a password of one's own");
  await nina.translated("#own-password", "a password of one's own");
  await shot(nina, "password-forced");
  await fill(nina, "#own-password", { "new-password": NEW_PASSWORD, "new-password-again": NEW_PASSWORD });
  await nina.click("#own-password button[type=submit]");
  await visible(nina, "#view-quick");
  await shows(nina, "#flash", "password.changed");
  check((await nina.innerText("#who-button")).includes("nina · viewer"), "then the page that was asked for opens");

  // ---- the menu at the name, by keyboard
  const elsewhere = await visitor(browser, pseudo, "nina elsewhere");
  await elsewhere.goto(n.base + "/ui/#/quick");
  await w.signIn(elsewhere, person("nina", NEW_PASSWORD));
  await visible(elsewhere, "#view-quick");
  await nina.focus("#who-button");
  await nina.keyboard.press("ArrowDown");
  await keyboardAt(nina, "#who-password");
  await shows(nina, "#who-menu", "users.role_viewer");
  await nina.translated("#who-menu", "the menu at the name");
  await shot(nina, "menu");
  await nina.keyboard.press("ArrowDown");
  await keyboardAt(nina, "#who-sign-out");
  await nina.keyboard.press("Escape");
  await keyboardAt(nina, "#who-button");
  await hidden(nina, "#who-menu");
  check(true, "the menu works with the arrows and Escape, and the keyboard goes back to the name");
  await nina.keyboard.press("ArrowDown");
  await keyboardAt(nina, "#who-password");
  await nina.keyboard.press("Enter");
  await keyboardAt(nina, "#own-password input[name=current]");
  await nina.keyboard.type("not my password");
  await fill(nina, "#own-password", { "new-password": NEW_PASSWORD + " 2", "new-password-again": NEW_PASSWORD + " 2" });
  await nina.keyboard.press("Enter");
  await shows(nina, "#own-current-error", "password.wrong_current");
  check(!(await nina.isVisible("#again")) && await nina.isVisible("#view-quick"), "a wrong password there is an error at its field and signs nobody out");
  await fill(nina, "#own-password", { current: NEW_PASSWORD });
  await nina.keyboard.press("Enter");
  await hidden(nina, "#own-password");
  await shows(nina, "#flash", "password.changed");
  await visible(elsewhere, "#again");
  check(!(await nina.isVisible("#again")), "with another password the other sessions of the account end, and this one goes on");
  await elsewhere.context().close();

  // ---- signing out
  const was = await session(nina);
  await nina.evaluate(() => sessionStorage.setItem("opentag.import", "of nina"));
  await nina.click("#who-button");
  await nina.click("#who-sign-out");
  await visible(nina, "#view-login form");
  check((await nina.evaluate(() => sessionStorage.length)) === 0, "nothing of the account is left in the tab");
  const old = await fetch(n.base + "/api/v1/whoami", { headers: { "X-OpenTag-Session": was } });
  check(old.status === 401 && (await old.json()).reason === "session_ended", "the engine was told, and the session is no good any more");
  await nina.context().close();
}

// ---------------------------------------------------------------------------------------------- the page Users
async function usersPage(browser, pseudo, n) {
  const page = await visitor(browser, pseudo, "users");
  for (const s of ["nora", "nina", "otto"]) page.known.add(s);
  const row = (name) => page.locator(`tr[data-user=${name}]`);
  const buttons = (name) => row(name).locator("button:visible").count();
  const act = async (name, what) => { await row(name).getByRole("button", { name: words("users.title_" + what, { name }) }).click(); await visible(page, "#users-dlg"); };
  const submit = () => page.click("#users-dlg button[type=submit]");
  const account = async (name) => (await http(n.port, "GET", "/api/v1/users", ADMIN)).json.users.find((u) => u.name === name);
  await page.goto(n.base + "/ui/#/tree");
  await w.signIn(page, ADMIN);
  await page.click(".nav a[href='#/users']");
  await visible(page, "tr[data-user=ada]");
  await waitFor(async () => (await row("ada").innerText()).includes("ago"), "the last sign-in of ada", 15000);
  check((await row("vera").innerText()).includes("viewer") && (await buttons("vera")) === 4, "the table has the name, the role and the state of everybody, and what can be done");
  check((await buttons("ada")) === 0 && (await row("ada").innerText()).replace(/[⟦⟧]/g, "").includes(words("users.own_note")), "one's own account has no buttons, and says why");
  for (const role of ["viewer", "operator", "admin"]) await shows(page, "#view-users .roles", "users.role_" + role);
  check(!(await page.isVisible("#users-pair")) && !(await page.isVisible("#users-blocked")), "no notice where there is nothing to say");
  await page.translated("#view-users", "the page Users");
  await shot(page, "users");

  // ---- add
  await page.click("#users-add");
  await keyboardAt(page, "#users-dlg input[name=new-name]");
  await page.keyboard.type("nora");
  await fill(page, "#users-dlg", { "new-password": "NORA", "new-password-again": "NORA" });
  await submit();
  await shows(page, "#users-password-error", "password.too_short", { n: 10 });
  await readable(page, "#users-dlg", "adding a user");
  await page.translated("#users-dlg", "adding a user");
  await shot(page, "users-add");
  await page.check("#users-dlg input[value=operator]");
  await fill(page, "#users-dlg", { "new-name": "Vera", "new-password": PASSWORD, "new-password-again": PASSWORD });
  await submit();
  await shows(page, "#users-name-error", "users.refused_name_taken", { name: "Vera" });
  await fill(page, "#users-dlg", { "new-name": "nora" });
  await submit();
  await hidden(page, "#users-dlg");
  await shows(page, "#flash", "users.done_add", { name: "nora" });
  await visible(page, "tr[data-user=nora]");
  let nora = await account("nora");
  check(nora.role === "operator" && nora.enabled && nora.change_password, "nora is an operator who has to choose a password");

  // ---- role, disable, enable, password, delete
  await act("nora", "role");
  check(await page.isChecked("#users-dlg input[value=operator]"), "the dialog begins with the role that nora has");
  await page.translated("#users-dlg", "another role");
  await page.check("#users-dlg input[value=viewer]");
  await submit();
  await hidden(page, "#users-dlg");
  check((await account("nora")).role === "viewer", "nora is a viewer now");
  for (const [what, enabled] of [["disable", false], ["enable", true]]) {
    await act("nora", what);
    await shows(page, "#users-dlg", "users.effect_" + what, { name: "nora" });
    await page.translated("#users-dlg", what);
    await submit();
    await hidden(page, "#users-dlg");
    check((await account("nora")).enabled === enabled, "nora can be asked to " + what);
    await waitFor(async () => (await row("nora").innerText()).includes(words(enabled ? "users.enabled" : "users.disabled")), "the state in the table", 15000);
  }
  await act("nora", "password");
  await page.uncheck("#users-dlg input[name=has-to-choose]");
  await shows(page, "#users-dlg", "users.choose_own_off");
  await fill(page, "#users-dlg", { "new-password": NEW_PASSWORD, "new-password-again": NEW_PASSWORD });
  await page.translated("#users-dlg", "a new password");
  await submit();
  await hidden(page, "#users-dlg");
  check((await http(n.port, "GET", "/api/v1/whoami", person("nora", NEW_PASSWORD))).json.change_password === false, "nora has the new password, and may keep it");
  await act("nora", "delete");
  await page.keyboard.press("Escape");
  await hidden(page, "#users-dlg");
  check(await account("nora") !== undefined, "Escape deletes nobody");
  await act("nora", "delete");
  await page.translated("#users-dlg", "deleting");
  await shot(page, "users-delete");
  await submit();
  await row("nora").waitFor({ state: "detached" });
  check(await account("nora") === undefined, "nora is deleted");

  // ---- the filter
  await page.fill("#view-users input[name=filter]", "VER");
  await waitFor(async () => (await page.locator("tr[data-user]").count()) === 1, "one account in the table", 15000);
  await page.fill("#view-users input[name=filter]", "nobody at all");
  await shows(page, "#view-users", "users.none_found");
  await page.fill("#view-users input[name=filter]", "");

  // ---- the file cannot be written any more, with a dialog open
  const lock = path.join(n.dir, "users.json.lock");
  await act("vera", "disable");
  fs.rmSync(lock, { force: true });
  fs.mkdirSync(lock);
  await expecting(/status of 503/, async () => { await submit(); await visible(page, "#users-error"); });
  check((await page.innerText("#users-error")).includes("users.json"), "the dialog says why the engine refuses, and stays");
  await page.keyboard.press("Escape");
  await visible(page, "#users-blocked");
  await waitFor(async () => (await page.locator("#view-users button:visible").count()) === 0, "the buttons to go", 15000);
  check(true, "no button is left that would be refused");
  await page.translated("#view-users", "accounts that cannot be changed");
  await shot(page, "users-read-only");
  fs.rmdirSync(lock);

  // ---- a viewer
  const vera = await visitor(browser, pseudo, "vera");
  await vera.goto(n.base + "/ui/#/users");
  await w.signIn(vera, VIEWER);
  await shows(vera, "#users-not-admin", "users.for_admins");
  check(!(await vera.isVisible(".nav a[href='#/users']")) && !(await vera.isVisible("#users-table")) && !(await vera.isVisible("#users-add")), "a viewer sees no accounts and no way there");
  await vera.translated("#view-users", "the page Users for a viewer");

  // ---- an admin who becomes an operator while the page is open
  check((await http(n.port, "POST", "/api/v1/users", ADMIN, { name: "olga", role: "admin", password: PASSWORD, change_password: false })).status === 201, "olga is an admin too");
  const olga = await visitor(browser, pseudo, "olga");
  await olga.goto(n.base + "/ui/#/users");
  await w.signIn(olga, person("olga"));
  await olga.locator("tr[data-user=vera]").getByRole("button", { name: words("users.title_password", { name: "vera" }) }).click();
  await fill(olga, "#users-dlg", { "new-password": NEW_PASSWORD });
  check((await http(n.port, "PATCH", "/api/v1/users/olga", ADMIN, { role: "operator" })).status === 200, "and then an operator");
  await visible(olga, "#again");
  await fill(olga, "#again", { password: PASSWORD });
  await olga.keyboard.press("Enter");
  await hidden(olga, "#again");
  await shows(olga, "#users-not-admin", "users.for_admins");
  await hidden(olga, "#users-dlg");
  check(true, "the dialog she had open is closed");
  const seen = () => olga.locator("#view-users table:visible, #view-users button:visible, #view-users .error:visible").count();
  check((await seen()) === 0, "the page has no account and no button for her any more");
  await waitFor(async () => (await olga.locator("tr[data-user]").count()) === 0, "the page to forget the accounts", 30000);
  check((await seen()) === 0 && (await olga.inputValue("#users-dlg input[name=new-password]")) === "", "and forgets those it had, and the password she typed for one");
  for (const p of [page, vera, olga]) await p.context().close();
}

// ---- where the accounts are changed on the command line only, in a pair of two nodes; and for the app, which is an admin without an account
async function usersElsewhere(browser, pseudo) {
  const pair = `redundancy:\n  enabled: true\n  pair: plant-a\n  priority: primary\n  peer: 127.0.0.1:1\n  listen: 127.0.0.1:${await w.freePort()}\n  secret_env: UI_PAIR\n  witness: {kind: host, host: '127.0.0.1:1'}\n`;
  process.env.UI_PAIR = "an invented secret of the pair";
  const strict = await node("strict" + pseudo, { people: { ada: "admin", vera: "viewer" }, settings: "  manage_users: command_line\n" });
  const open = await node("open" + pseudo, { people: null, settings: "  manage_users: command_line\n" });
  const two = await node("pair" + pseudo, { people: { ada: "admin", vera: "viewer" }, more: pair });
  const page = await visitor(browser, pseudo, "command line only");
  await page.goto(strict.base + "/ui/#/users");
  await w.signIn(page, ADMIN);
  await visible(page, "tr[data-user=vera]");
  await shows(page, "#users-blocked", "users.refused_command_line");
  check((await page.locator("#view-users button:visible").count()) === 0, "nothing can be changed here, so there is no button");
  await page.translated("#view-users", "accounts of the command line");

  await page.goto(open.base + "/ui/#/tree");
  await shows(page, "#no-accounts", "shell.first_account_command");
  check(!(await page.isVisible("#no-accounts a")) && !(await page.isVisible("#view-setup")), "the first account is made with the command, and the page offers nothing else");
  await page.translated("#no-accounts", "the first account on the command line");

  await page.goto(two.base + "/ui/#/users");
  await w.signIn(page, ADMIN);
  await shows(page, "#users-pair", "users.pair");
  await page.click("tr[data-user=vera] button.danger");
  await shows(page, "#users-dlg", "users.pair");
  await page.keyboard.press("Escape");
  await page.click("#who-button");
  await page.click("#who-password");
  await shows(page, "#own-password", "password.pair");
  check(true, "in a pair the page says that the other node has accounts of its own");
  await page.translated("#own-password", "one's own password in a pair");
  await shot(page, "password-pair");
  await page.context().close();

  // ---- the engine of the desktop app, with one admin who has an account
  const n = await node("app" + pseudo, { people: { ada: "admin", otto: "operator" } });
  await n.stop();
  const secret = "7a".repeat(32);
  const child = w.spawnLogged(path.resolve(process.argv[2]), ["run", "--child", "--config", n.dir, "--log-file", path.join(n.dir, "app.log"), "--api-port", String(n.port)],
    { cwd: n.dir, env: Object.assign({}, process.env, { OPENTAG_APP_SECRET: secret }), stdio: ["pipe", "pipe", "pipe"] }, "app");
  await waitFor(() => /"port":/.test(child.out), "the engine of the app");
  const app = await visitor(browser, pseudo, "desktop");
  await app.addInitScript((s) => sessionStorage.setItem("opentag.session", s), secret);
  await app.goto(n.base + "/ui/#/users");
  await visible(app, "tr[data-user=otto]");
  check((await app.innerText("#who-text")).includes("desktop") && !(await app.isVisible("#who-button")), "the app has no password to change and does not sign out");
  check((await app.innerText("tr[data-user=ada]")).replace(/[⟦⟧]/g, "").includes(words("users.last_admin_note")), "the last admin says why it stays");
  check((await app.locator("tr[data-user=ada] button:visible").count()) === 1 && (await app.locator("tr[data-user=otto] button:visible").count()) === 4, "its password can be changed, and nothing else");
  await app.translated("#view-users", "the page Users in the app");
  await app.context().close();
}

// ---------------------------------------------------------------------------------------------- on a phone
async function phone(browser, n) {
  const page = await visitor(browser, false, "phone", { size: { width: 390, height: 844 } });
  await page.emulateMedia({ colorScheme: "dark" });
  await page.goto(n.base + "/ui/#/users");
  await visible(page, "#view-login form");
  await fits(page, "#view-login", "the login page");
  await w.signIn(page, ADMIN);
  await visible(page, "tr[data-user=ada]");
  await fits(page, "#view-users", "the page Users");
  await shot(page, "phone-users");
  await page.click("#who-button");
  await fits(page, "#who-menu", "the menu at the name");
  await page.click("#who-password");
  await fits(page, "#own-password", "one's own password");
  await keyboardAt(page, "#own-password input");
  await page.keyboard.press("Escape");
  await page.click("#users-add");
  await fits(page, "#users-dlg", "adding a user");
  await page.click("#users-dlg button[type=submit]", { trial: true });
  await shot(page, "phone-users-add");
  await fetch(n.base + "/api/v1/logout", { method: "POST", headers: { "X-OpenTag-Session": await session(page) } });
  await visible(page, "#again");
  await fits(page, "#again", "signing in again, over a dialog");
  await page.click("#again button[type=submit]", { trial: true });
  await shot(page, "phone-again");
  await fill(page, "#again", { password: PASSWORD });
  await page.keyboard.press("Enter");
  await hidden(page, "#again");
  check(await page.isVisible("#users-dlg"), "the dialog that was open is still open");
  await page.context().close();
}

async function main() {
  w.makeTmp();
  const browser = await w.launch();
  try {
    for (const pseudo of [false, true]) {
      w.setShooting(!pseudo);
      console.log(pseudo ? "---- in the pseudo language" : "---- in English");
      const n = await node("main" + pseudo, { people: { ada: "admin", vera: "viewer", otto: "operator", nina: { role: "viewer", change_password: true } } });
      await ownAccount(browser, pseudo, n);
      await usersPage(browser, pseudo, n);
      if (!pseudo) await phone(browser, n);
      await usersElsewhere(browser, pseudo);
    }
    check(problems.length === 0, "no console errors, page errors or CSP violations: " + problems.join("; "));
  } catch (e) {
    await w.keepFailure();
    throw e;
  } finally {
    await browser.close();
  }
}

main().then(() => w.cleanup(0)).catch((e) => { console.error(e); w.dump(); console.error(problems.join("\n")); w.cleanup(1); });
