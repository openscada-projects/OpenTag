// The launcher of the desktop app. It draws the state that the app sends, and hands on what is asked for: three commands
// (`state`, `act`, `open`) and one event (`state`). It opens no connection itself.
(function () {
  "use strict";
  var CHECK_MS = 10000;                          // how often the engines are asked, while somebody can see the answer
  var SWITCHES = ["keep_in_tray", "start_engine_on_launch", "open_last_on_launch"];
  // how the bundled engine is, as the marks of the others say it
  var PHASES = { stopped: "off", starting: "busy", running: "fine", stopping: "busy", waiting: "attention", failed: "down" };
  var tauri = window.__TAURI__;
  var form = byId("form");
  var editing = null;                            // the engine in the editor; null adds one
  var shown = null;                              // the state that is drawn

  function byId(id) { return document.getElementById(id); }
  function tell(id, text) { byId(id).textContent = text || ""; byId(id).hidden = !text; }
  function invoke(command, args) { return tauri.core.invoke(command, args); }

  // Do something the person asked for. `where` takes the problem if there is one.
  function act(action, where) {
    tell("answer", "");
    tell(where || "problem", "");
    return invoke("act", { action: action }).then(function (answer) { tell("answer", answer); return true; },
      function (problem) { tell(where || "problem", String(problem)); return false; });
  }

  // An engine may have to start first: the button waits with it.
  function open(id, button) {
    tell("problem", "");
    button.disabled = true;
    invoke("open", { id: id }).catch(function (problem) { tell("problem", String(problem)); })
      .then(function () { button.disabled = false; });
  }

  // ----------------------------------------------------------------------------------------------------------- drawing

  function draw(state) {
    var first = !shown;
    shown = state;
    var lines = state.notices.map(function (text) {
      var p = document.createElement("p");
      p.className = "warn";
      p.textContent = text;
      return p;
    });
    byId("notices").replaceChildren.apply(byId("notices"), lines);
    if (state.problem) tell("problem", state.problem);
    var last = state.settings.last;
    byId("open-last").hidden = !last || last.id === "bundled"; // that one is at the top anyway
    byId("open-last").textContent = last ? "Open " + last.name : "";
    drawEngine(state.engine);
    drawNodes(state.nodes);
    drawSettings(state);
    byId("empty").hidden = state.nodes.length > 0;
    byId("foot").textContent = "opentag desktop " + state.version;
    if (first) check();
  }

  function drawEngine(engine) {
    byId("engine").hidden = byId("engine-setting").hidden = byId("quit-note").hidden = !engine;
    if (!engine) return;
    byId("engine").className = "card " + PHASES[engine.phase];
    byId("engine-text").textContent = engine.text;
    byId("engine-start").disabled = ["starting", "running"].indexOf(engine.phase) >= 0;
    byId("engine-stop").disabled = ["stopped", "stopping", "failed"].indexOf(engine.phase) >= 0;
    byId("engine-config").textContent = engine.config;
    byId("engine-log").textContent = engine.log;
    byId("engine-end").hidden = !engine.log_end;
    byId("engine-log-end").textContent = engine.log_end || "";
  }

  // The items stay, so that the keyboard keeps its place in the list while it is drawn again.
  function drawNodes(nodes) {
    var list = byId("nodes");
    var items = {};
    // what is gone goes first: an item that is moved loses the focus
    Array.from(list.children).forEach(function (item) {
      if (nodes.some(function (n) { return n.id === item.dataset.id; })) items[item.dataset.id] = item; else item.remove();
    });
    nodes.forEach(function (node, at) {
      var item = items[node.id] || newItem(node.id);
      if (list.children[at] !== item) list.insertBefore(item, list.children[at] || null);
      item.className = "card " + node.health;
      item.querySelector(".name").textContent = node.name;
      item.querySelector(".address").textContent = [node.address, node.user, node.has_password ? "password in the keychain" : ""]
        .filter(Boolean).join(" · ");
      item.querySelector(".text").textContent = node.text;
      item.querySelector(".cleartext").hidden = !node.cleartext;
      ["open", "edit", "delete"].forEach(function (what) {
        item.querySelector("." + what).setAttribute("aria-label", item.querySelector("." + what).textContent + " " + node.name);
      });
    });
  }

  function newItem(id) {
    var item = byId("node").content.firstElementChild.cloneNode(true);
    function node() { return shown.nodes.find(function (n) { return n.id === id; }); }
    item.dataset.id = id;
    item.querySelector(".open").addEventListener("click", function (ev) { open(id, ev.target); });
    item.querySelector(".edit").addEventListener("click", function () { edit(node()); });
    item.querySelector(".delete").addEventListener("click", function () {
      if (window.confirm("Delete " + node().name + (node().has_password ? " and its password?" : "?"))) act({ do: "delete", id: id });
    });
    return item;
  }

  function drawSettings(state) {
    var settings = state.settings;
    SWITCHES.forEach(function (name) { byId(name).checked = settings[name]; });
    byId("keep_in_tray").disabled = !state.tray;
    byId("no-tray").hidden = state.tray;
    byId("start_at_login").checked = !!settings.start_at_login;
    byId("start_at_login").disabled = settings.start_at_login === null;
  }

  // ------------------------------------------------------------------------------------------------------------ asking

  function check(id) {
    if (!document.hidden && shown.nodes.length) invoke("act", { action: { do: "check", id: id || null } }).catch(function () {});
  }

  function edit(node) {
    editing = node || null;
    byId("editor-title").textContent = node ? "Edit " + node.name : "Add engine";
    form.reset();
    form.elements.name.value = node ? node.name : "";
    form.elements.base_url.value = node ? node.address : "";
    form.elements.user.value = node ? node.user : "";
    form.elements.password.placeholder = node && node.has_password ? "leave empty to keep the stored one" : "";
    byId("clear").hidden = !(node && node.has_password);
    tell("form-problem", "");
    tell("problem", "");                         // what is corrected here is no problem any more
    byId("editor").showModal();
  }

  form.addEventListener("submit", function (ev) {
    ev.preventDefault();
    var known = shown.nodes.map(function (n) { return n.id; });
    var node = { id: editing ? editing.id : null, clear_password: form.elements.clear_password.checked };
    ["name", "base_url", "user", "password"].forEach(function (name) { node[name] = form.elements[name].value; });
    act({ do: "save", node: node }, "form-problem").then(function (saved) {
      if (!saved) return;
      form.reset();                              // the password does not stay in the page
      byId("editor").close();
      invoke("state").then(function (state) {
        draw(state);
        state.nodes.forEach(function (n) { if (n.id === node.id || known.indexOf(n.id) < 0) check(n.id); });
      });
    });
  });

  if (!tauri) return tell("problem", "This page is a part of the opentag desktop app.");
  byId("cancel").addEventListener("click", function () { form.reset(); byId("editor").close(); });
  byId("add").addEventListener("click", function () { edit(null); });
  byId("open-last").addEventListener("click", function (ev) { open(shown.settings.last.id, ev.target); });
  byId("engine-open").addEventListener("click", function (ev) { open("bundled", ev.target); });
  byId("engine-start").addEventListener("click", function () { act({ do: "start_engine" }); });
  byId("engine-stop").addEventListener("click", function () { act({ do: "stop_engine" }); });
  SWITCHES.forEach(function (name) {
    byId(name).addEventListener("change", function (ev) {
      var switches = {};
      switches[name] = ev.target.checked;
      act({ do: "set", switches: switches }).then(function (done) { if (!done) drawSettings(shown); });
    });
  });
  byId("start_at_login").addEventListener("change", function (ev) { act({ do: "start_at_login", wanted: ev.target.checked }); });
  document.addEventListener("visibilitychange", function () { if (shown) check(); });
  window.setInterval(function () { if (shown) check(); }, CHECK_MS);
  // first listen, then ask: no change is missed in between
  tauri.event.listen("state", function (event) { draw(event.payload); })
    .then(function () { return invoke("state"); }).then(draw)
    .catch(function (problem) { tell("problem", String(problem)); });
}());
