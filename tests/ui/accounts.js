"use strict";
// The people of the browser tests: their accounts in the users.json of an engine (RFC 0005), and how they sign in. Not a test.
const fs = require("fs");
const path = require("path");

// Everybody has the same password, hashed with the least that argon2id can cost: it protects nothing.
const PASSWORD = "a test password";
const HASH = "$argon2id$v=19$m=8,t=1,p=1$b3BlbnRhZy10ZXN0LXVpIQ$dRtHvhoYIUfWh+/k1XIT1hIOAUcdPBjyzXVb2NpYUik";

// who somebody is, for `signIn` below and for `login` and `http` of live_world.js
const person = (name, password = PASSWORD) => name + ":" + password;
// the header of a request that somebody makes without the page
const basic = (who) => ({ Authorization: "Basic " + Buffer.from(who).toString("base64") });

// `people`: `{ada: "admin", otto: {role: "operator", enabled: false, change_password: true}}`; `dir` has the node.yaml
function writeAccounts(dir, people) {
  const users = Object.entries(people).map(([name, is]) =>
    Object.assign({ name, role: is, enabled: true, change_password: false, password: HASH }, typeof is === "string" ? {} : is));
  fs.writeFileSync(path.join(dir, "users.json"), JSON.stringify({ version: 1, tokens_converted: true, users }, null, 2), { mode: 0o600 });
}

// on the login page
async function signIn(page, who) {
  const [name, password] = [who.slice(0, who.indexOf(":")), who.slice(who.indexOf(":") + 1)];
  await page.waitForSelector("#view-login form", { state: "visible" });
  await page.fill("#view-login input[name=username]", name);
  await page.fill("#view-login input[name=password]", password);
  await page.click("#view-login button[type=submit]");
  await page.waitForSelector("#view-login", { state: "detached" });
}

module.exports = { PASSWORD, person, basic, writeAccounts, signIn };
