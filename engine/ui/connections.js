// Connections (RFC 0006 section 10.3): where the streams of this node send to. A broker, a web service, a database or a folder
// has its address and its login here under a name, and a stream says only the name. This file has two mixins: `connections` is
// the list on the Streams page, `connectionDialog` the dialog that makes or changes one. The dialog is a component of its
// own beside the pages, so it opens over the stream editor too and nothing that was typed there is lost.
// `ui` is the little of app.js they need.
//
// Secrets go in and never come out: the engine says only whether one is set, and a field that is left empty keeps it.
(function () {
  "use strict";
  var NAME = /^[a-z0-9][a-z0-9-]{0,39}$/;
  var ROWS = 100;                 // the list draws no more
  var FILTER_FROM = 10;           // and has a filter when there are more than this

  // ---- the fields of each kind, in the order of the form. `need`: not without it; `more`: behind "More settings"
  var USERNAME = { key: "username", control: "text" };
  var USER = { key: "user", control: "text", secret: true, need: true };
  var TOKEN = { key: "token", control: "password", secret: true, need: true };
  var PASSWORD = { key: "password", control: "password", secret: true, need: true };
  var PASSWORD_IF_ANY = { key: "password", control: "password", secret: true };
  var CA_FILE = { key: "ca_file", control: "text", more: true };
  var TRUST = { key: "trust_server_certificate", control: "check", value: false, more: true };
  function text(key) { return { key: key, control: "text", need: true }; }
  function lines(key) { return { key: key, control: "lines", need: true }; }
  function port(number) { return { key: "port", control: "number", value: String(number), lo: 1, hi: 65535 }; }
  function wait(key, ms) { return { key: key, control: "number", value: String(ms), lo: 100, hi: 600000, more: true }; }
  function tls(on) { return { key: "tls", control: "check", value: on }; }
  function choice(key, options) { return { key: key, control: "select", value: "none", options: options }; }
  function database(number, more) {
    return [text("host"), port(number), text("database"), tls(true), USER, PASSWORD_IF_ANY, CA_FILE].concat(more, wait("statement_timeout_ms", 30000));
  }
  var KINDS = {
    mqtt: [text("host"), port(1883), tls(false), USERNAME, PASSWORD_IF_ANY, { key: "client_id", control: "text", more: true }],
    http: [text("base_url"), choice("auth", ["none", "bearer_env", "basic_env"]), Object.assign({ need: true }, USERNAME), TOKEN, PASSWORD, wait("timeout_ms", 5000)],
    postgres: database(5432, []),
    mysql: database(3306, [TRUST]),
    sqlserver: database(1433, [TRUST]),
    kafka: [lines("brokers"), tls(false), choice("sasl", ["none", "plain", "scram_sha_256", "scram_sha_512"]), USER, PASSWORD, CA_FILE, wait("timeout_ms", 10000)],
    nats: [lines("servers"), tls(false), choice("auth", ["none", "token_env", "user_env"]), TOKEN, USER, PASSWORD, CA_FILE, wait("timeout_ms", 5000)],
    file: [Object.assign({ value: "data/exports" }, text("directory"))],
  };
  // the login a choice of `auth` or `sasl` asks for; a kind without such a choice shows all it has
  var LOGIN = { none: [], bearer_env: ["token"], token_env: ["token"], basic_env: ["username", "password"], user_env: ["user", "password"] };
  var PORTS = { plain: "1883", tls: "8883" };
  var DATABASES = ["postgres", "mysql", "sqlserver"];         // they have the same hints

  // Has the field a meaning with the values `v` of the others?
  function applies(key, v) {
    if (key === "token" || key === "user" || key === "username" || key === "password") {
      var by = v.sasl || v.auth;
      return !by || (LOGIN[by] || LOGIN.user_env).indexOf(key) !== -1;
    }
    if (key === "trust_server_certificate") return !!v.tls;
    if (key === "ca_file") return (!!v.tls || /tls:\/\//.test(v.servers || "")) && !v.trust_server_certificate;
    return true;
  }
  function rowsOf(d) { return d.parts[0].rows.concat(d.parts[1].rows); }
  function valuesOf(d) { var v = {}; rowsOf(d).forEach(function (r) { v[r.key] = r.value; }); return v; }
  function split(value) { return String(value).split(/[\n,]/).map(function (l) { return l.trim(); }).filter(Boolean); }

  // what the settings of a connection say of the place its data goes to
  function placeOf(kind, s) {
    if (kind === "http") return s.base_url;
    if (kind === "file") return s.directory;
    if (kind === "kafka") return (s.brokers || []).join(", ");
    if (kind === "nats") return (s.servers || []).join(", ");
    return s.host + ":" + s.port + (s.database ? "/" + s.database : "");
  }

  window.opentagMixins = window.opentagMixins || {};

  // ------------------------------------------------------------------------------------------------ the list
  window.opentagMixins.connections = function (ui) {
    var tr = ui.tr, call = ui.call, enc = ui.enc;

    // the running link of a connection as a colour and a word. Only MQTT has a session: the other kinds are known to work once
    // something went through. `page` is the Streams page: its `list`, and in `run` and `runById` what the engine has loaded
    function stateOf(c, link, page) {
      if (link) return link.connected === false ? ["no", "down"] : link.delivered === 0 ? ["unknown", "ready"] : ["yes", "up"];
      if (!c.used_by.length) return ["unknown", "unused"];
      var on = page.list.filter(function (s) { return s.enabled !== false && c.used_by.indexOf(s.id) !== -1; });
      if (!on.length) return ["unknown", "off"];
      var loaded = on.some(function (s) { var r = page.runById[s.id]; return r && r.state !== "disabled"; });
      return ["unknown", loaded && page.run.running === false ? "stopped" : "reload"];
    }

    return {
      cn: { list: [], loaded: false, revision: "", loadError: "", error: "", ask: "", busy: false, q: "", places: {}, placesOf: "" },

      // the tab of the page is in its address: #/streams/connections
      cnTab: function () { return Alpine.store("app").route.arg === "connections"; },
      cnMayEdit: function () { return !!Alpine.store("app").streamsWritable; },

      cnLoad: function () {
        var self = this;
        return call("GET", "/api/v1/connections").then(function (r) {
          self.cn.list = r.connections || []; self.cn.revision = r.revision || ""; self.cn.loaded = true; self.cn.loadError = "";
          return self.cnLoadPlaces();
        }).catch(function (e) { self.cn.loaded = true; self.cn.loadError = e.message; });
      },
      // the addresses are for admins only, one answer for each connection; asked for again when the configuration has changed
      cnLoadPlaces: function () {
        var self = this, revision = this.cn.revision;
        if (!this.cnMayEdit() || this.cn.placesOf === revision) return;
        return Promise.all(this.cn.list.slice(0, ROWS).map(function (c) {
          return call("GET", "/api/v1/connections/" + enc(c.name)).then(function (r) { return [c.name, placeOf(r.type, r.settings || {})]; });
        })).then(function (all) {
          var places = {};
          all.forEach(function (one) { places[one[0]] = one[1]; });
          self.cn.places = places; self.cn.placesOf = revision;
        }).catch(function () { /* the next tick tries again */ });
      },

      cnFound: function () {
        var q = this.cn.q.trim().toLowerCase(), places = this.cn.places;
        return this.cn.list.filter(function (c) {
          return !q || [c.name, tr("connections.kind_" + c.type), places[c.name] || ""].concat(c.used_by).join("\n").toLowerCase().indexOf(q) !== -1;
        });
      },
      cnRows: function () {
        var self = this, places = this.cn.places, links = {};
        ((this.run && this.run.connections) || []).forEach(function (l) { links[l.name] = l; });
        return this.cnFound().slice(0, ROWS).map(function (c) {
          var link = links[c.name], state = stateOf(c, link, self);
          return { name: c.name, kind: tr("connections.kind_" + c.type), place: places[c.name] || "", unused: !c.used_by.length,
                   users: c.used_by.map(function (id) { return { id: id, href: ui.href("stream", id) }; }),
                   dot: "dl-dot dl-dot-" + state[0], state: tr("connections.state_" + state[1]), error: (link && link.last_error) || "" };
        });
      },
      cnMore: function () { var n = this.cnFound().length - ROWS; return n > 0 ? tr("connections.more_rows", { n: n }) : ""; },
      cnHasFilter: function () { return this.cn.list.length > FILTER_FROM; },
      cnNone: function () { return this.cn.loaded && !this.cn.loadError && !this.cn.list.length; },
      cnNoneFound: function () { return this.cn.list.length > 0 && !this.cnFound().length; },
      cnError: function () { return this.cn.error || this.cn.loadError; },

      cnNew: function () { this.cnEdit(""); },
      cnEdit: function (name) {
        var self = this;
        this.cn.error = ""; this.cn.ask = "";
        ui.openConnection({ name: name, done: function () { self.cnLoad(); } });
      },

      // ---- delete, with a question; one that a stream sends over is not deleted, and the page says so before the engine does
      cnAskDelete: function (name) { this.cn.error = ""; this.cn.ask = name; ui.focusDialog("connections-confirm"); },
      cnKeep: function () { this.cn.ask = ""; },
      cnAsked: function () { var ask = this.cn.ask; return this.cn.list.filter(function (c) { return c.name === ask; })[0] || { used_by: [] }; },
      cnInUse: function () { return this.cnAsked().used_by.length > 0; },
      cnAskText: function () {
        return this.cnInUse() ? tr("connections.in_use", { name: this.cn.ask, streams: this.cnAsked().used_by.join(", ") }) : tr("connections.confirm_delete", { name: this.cn.ask });
      },
      cnDelete: function () {
        var self = this, name = this.cn.ask;
        this.cn.busy = true; this.cn.error = "";
        call("DELETE", "/api/v1/connections/" + enc(name), { rev: this.cn.revision }).then(function () {
          ui.shellFlash(tr("connections.deleted", { name: name }), "ok"); ui.changed();
        }).catch(function (e) {
          self.cn.error = e.status === 412 || e.status === 428 ? tr("connections.changed_meanwhile") : e.message;
        }).then(function () { self.cn.busy = false; self.cn.ask = ""; return self.cnLoad(); });
      },
    };
  };

  // ------------------------------------------------------------------------------------------------ the dialog
  window.opentagMixins.connectionDialog = function (ui) {
    var tr = ui.tr, call = ui.call, enc = ui.enc;

    function blank() {
      return { open: false, ready: false, isNew: true, name: "", nameError: "", names: [], types: [], kind: "", revision: "", dirs: [], more: false,
               parts: [{ id: "main", rows: [] }, { id: "more", rows: [] }], general: [], busy: false, test: { busy: false, css: "", text: "" }, done: null };
    }
    // the rows of the form for `kind`, filled with the settings `s` and with what is known of the secrets
    function partsOf(kind, s, secrets) {
      var rows = KINDS[kind].map(function (field) {
        var value = s[field.key], first = field.value === undefined ? "" : field.value;
        if (value === undefined || value === null) value = first;
        else if (field.control === "lines") value = value.join("\n");
        else if (field.control !== "check") value = String(value);
        var secret = (field.secret && secrets[field.key]) || {};
        return Object.assign({}, field, { value: value, first: first, isSet: !!secret.set, keptBy: secret.kept_by || "", error: "", css: field.control === "check" ? "field check" : "field" });
      });
      return [{ id: "main", rows: rows.filter(function (r) { return !r.more; }) }, { id: "more", rows: rows.filter(function (r) { return r.more; }) }];
    }

    return {
      cd: blank(), _onAsk: null, _onRoute: null, _asked: null, _tests: 0, _opened: 0,

      init: function () {
        var self = this;
        this._onAsk = function (ev) { self.cdOpen(ev.detail || {}); };
        window.addEventListener("opentag:connection", this._onAsk);
        ui.routed(this, function () { if (this.cd.open) this.cdClose(); });       // the page below it is another one
      },
      destroy: function () { window.removeEventListener("opentag:connection", this._onAsk); ui.unrouted(this); },

      // `name`: the connection to change, or empty for a new one; `types`: the kinds to choose from; `done(saved)`: after a save
      cdOpen: function (what) {
        var self = this, d = blank(), mine = ++this._opened;      // an answer that comes after the dialog was closed is not used
        d.open = true; d.isNew = !what.name; d.name = what.name || ""; d.types = what.types || Object.keys(KINDS); d.done = what.done || null;
        this._asked = document.activeElement; this._tests += 1;
        this.cd = d;
        var asked = [call("GET", "/api/v1/connections")];
        if (what.name) asked.push(call("GET", "/api/v1/connections/" + enc(what.name)));
        Promise.all(asked).then(function (r) {
          if (mine !== self._opened) return;
          var all = r[0], one = r[1];
          self.cd.revision = all.revision || ""; self.cd.dirs = all.file_dirs || [];
          self.cd.names = (all.connections || []).map(function (c) { return c.name; });
          if (one) { self.cd.revision = one.revision || ""; self.cdFill(one.type, one.settings || {}, one.secrets || {}); }
          else if (d.types.length === 1) self.cdFill(d.types[0], {}, {});
        }).catch(function (e) { if (mine === self._opened) self.cd.general = [e.message]; }).then(function () {
          if (mine === self._opened) { self.cd.ready = true; ui.focusDialog("cn-dlg"); }
        });
      },
      // the keyboard goes back to the button that opened the dialog
      cdClose: function () {
        this.cd = blank(); this._tests += 1; this._opened += 1;
        if (this._asked && this._asked.isConnected) this._asked.focus();
      },

      // ---- the kind first, then the fields of it
      cdKind: function (kind) { return tr("connections.kind_" + kind); },
      cdAbout: function (kind) { return tr("connections.about_" + kind); },
      cdPicking: function () { return this.cd.ready && !this.cd.kind && !this.cd.general.length; },
      cdEditing: function () { return !!this.cd.kind; },
      cdMayPick: function () { return this.cd.isNew && this.cd.types.length > 1; },
      cdPick: function (kind) {
        this.cdFill(kind, this.cd.dirs.length ? { directory: this.cd.dirs[0] } : {}, {});
        this.$nextTick(function () { var box = document.querySelector("#cn-dlg input[name=cn-name]"); if (box) box.focus(); });
      },
      cdPickAgain: function () {
        this.cd.kind = ""; this.cd.general = []; this.cd.nameError = ""; this.cdTouched();
        this.$nextTick(function () { document.querySelector("#cn-kinds button").focus(); });
      },
      cdFill: function (kind, settings, secrets) {
        this.cd.kind = kind; this.cd.parts = partsOf(kind, settings, secrets);
        this.cd.more = this.cd.parts[1].rows.some(function (r) { return r.value !== r.first; });
      },
      cdTitle: function () {
        var d = this.cd;
        if (!d.isNew) return tr("connections.edit_title", { name: d.name, kind: d.kind ? this.cdKind(d.kind) : "" });
        return d.kind ? tr("connections.new_title_kind", { kind: this.cdKind(d.kind) }) : tr("connections.new_title");
      },

      // ---- one field
      cdShows: function (r) { return applies(r.key, valuesOf(this.cd)); },
      cdHasMore: function (part) { var self = this; return part.id === "more" && part.rows.some(function (r) { return self.cdShows(r); }); },
      cdPartOpen: function (part) { return part.id === "main" || this.cd.more; },
      cdMoreOpen: function () { return this.cd.more ? "true" : "false"; },
      cdToggleMore: function () { this.cd.more = !this.cd.more; },
      cdLabel: function (r) { return tr("connections.f_" + r.key); },
      cdOption: function (r, option) { return tr("connections." + r.key + "_" + option); },
      cdIsSet: function (r) { return r.isSet ? tr("connections.is_set") : ""; },
      cdHint: function (r) {
        if (r.isSet) return r.error ? "" : tr(r.keptBy === "environment" ? "connections.kept_environment" : "connections.kept");
        var of = (DATABASES.indexOf(this.cd.kind) !== -1 ? "sql" : this.cd.kind) + "_" + r.key;
        if (ui.hasText("connections.hint_" + of)) return tr("connections.hint_" + of, { dirs: this.cd.dirs.join(", ") });
        return ui.hasText("connections.hint_" + r.key) ? tr("connections.hint_" + r.key) : "";
      },
      cdInvalid: function (r) { return r.error ? "true" : null; },
      // a broker has another port for TLS: the usual one follows the box, a port of your own stays
      cdSwitched: function (r) {
        if (r.key !== "tls" || this.cd.kind !== "mqtt") return;
        var other = r.value ? PORTS.plain : PORTS.tls, usual = r.value ? PORTS.tls : PORTS.plain;
        rowsOf(this.cd).forEach(function (p) { if (p.key === "port" && p.value === other) p.value = usual; });
      },
      // the answer of a test is about what was in the form then
      cdTouched: function () { this._tests += 1; this.cd.test = { busy: false, css: "", text: "" }; },

      // ---- the form as a body of a request, or null with the errors at their fields
      cdBody: function () {
        var d = this.cd, v = valuesOf(d), body = { type: d.kind }, bad = false;
        var wrong = function (r, why) { r.error = why; bad = true; };
        d.general = []; d.nameError = "";
        rowsOf(d).forEach(function (r) {
          r.error = "";
          if (!applies(r.key, v)) return;
          if (r.control === "check") { body[r.key] = !!r.value; return; }
          var value = r.control === "password" ? String(r.value) : String(r.value).trim(), number = Number(value);
          if (r.more && value === r.first) return;               // as it is without
          if (r.control === "number" && !(value && Math.floor(number) === number && number >= r.lo && number <= r.hi)) return wrong(r, tr("connections.need_number", { lo: r.lo, hi: r.hi }));
          if (value) body[r.key] = r.control === "number" ? number : r.control === "lines" ? split(value) : value;
          else if (r.need && !r.isSet) wrong(r, tr("connections.need"));
        });
        if (d.kind === "mqtt" && body.password && !body.username) {
          rowsOf(d).forEach(function (r) { if (r.key === "username") wrong(r, tr("connections.need_username")); });
        }
        return bad ? null : body;
      },
      // an error of the engine goes to its field; the others are listed above the form
      cdTakeErrors: function (e) {
        var d = this.cd, v = valuesOf(d), rows = rowsOf(d), detail = e && e.data && e.data.detail;
        if (!Array.isArray(detail)) { d.general = [e && e.message ? e.message : String(e)]; return; }
        detail.forEach(function (x) {
          var key = x.loc && x.loc[0] === "body" ? String(x.loc[1] || "") : "", msg = String(x.msg || "");
          var row = rows.filter(function (r) { return r.key === key && applies(key, v); })[0];
          if (key && msg.indexOf(key + ": ") === 0) msg = msg.slice(key.length + 2);
          // "type the token again: base_url has changed": the field by the name it has here
          msg = msg.replace(/^(type the .*? again: )(\w+)/, function (_, asks, field) { return asks + (ui.hasText("connections.f_" + field) ? tr("connections.f_" + field) : field); });
          if (row) row.error = msg; else if (key === "name") d.nameError = msg; else d.general.push(msg);
        });
      },
      // the first field with an error gets the keyboard, also one that was behind "More settings"
      cdShowErrors: function () {
        if (this.cd.parts[1].rows.some(function (r) { return r.error; })) this.cd.more = true;
        this.$nextTick(function () { var field = document.querySelector("#cn-dlg [aria-invalid=true]"); if (field) field.focus(); });
      },

      // ---- try it: what is in the form, saved or not
      cdTest: function () {
        var self = this, body = this.cdBody(), mine = ++this._tests;
        var say = function (css, text) { self.cd.test = { busy: false, css: css, text: text }; };
        if (!body) { say("wz-test error", tr("connections.fix_fields")); this.cdShowErrors(); return; }
        if (!this.cd.isNew) body.name = this.cd.name;            // the secrets that are not in the form are those of it
        this.cd.test = { busy: true, css: "wz-test muted", text: tr("ws.testing") };
        call("POST", "/api/v1/connections/_test", { body: body }).then(function (r) {
          if (mine === self._tests) say(r.ok ? "wz-test ok" : "wz-test error", tr(r.ok ? "connections.test_ok" : "connections.test_failed", { message: r.message, ms: r.elapsed_ms }));
        }).catch(function (e) {
          if (mine !== self._tests) return;
          if (e.status !== 422) { say("wz-test error", e.message); return; }
          self.cdTakeErrors(e); self.cdShowErrors(); say("wz-test error", tr("connections.fix_fields"));
        });
      },

      // ---- save
      cdNameProblem: function () {
        var d = this.cd;
        if (!d.isNew) return "";
        d.name = d.name.trim();
        if (!NAME.test(d.name)) return tr(d.name ? "streams.bad_id" : "connections.need_name");
        return d.names.indexOf(d.name) !== -1 ? tr("connections.name_taken", { name: d.name }) : "";
      },
      cdSaveText: function () { return tr(this.cd.busy ? "connections.saving" : "ws.save"); },
      cdSave: function () {
        var self = this, d = this.cd, mine = this._opened;
        if (d.busy) return;
        var body = this.cdBody();
        d.nameError = this.cdNameProblem();
        if (!body || d.nameError) { this.cdShowErrors(); return; }
        body.name = d.name; d.busy = true;
        var over = d.revision, req = d.isNew ? call("POST", "/api/v1/connections", { body: body, rev: over }) : call("PUT", "/api/v1/connections/" + enc(d.name), { body: body, rev: over });
        req.then(function (r) {
          var said = tr(d.isNew ? "connections.created" : "connections.saved", { name: d.name });
          if (r.comments_lost && r.comments_lost.length) said += " " + tr("connections.comments_lost");
          if (mine === self._opened) self.cdClose();
          ui.shellFlash(said, "ok"); ui.changed();
          if (d.done) d.done({ name: d.name, over: over, revision: r.revision });
        }).catch(function (e) {
          if (mine !== self._opened) { ui.shellFlash(e.message, "error"); return; }
          self.cd.busy = false;
          if (e.status === 412 || e.status === 428) return self.cdReread();
          self.cdTakeErrors(e); self.cdShowErrors();
        });
      },
      // somebody else changed the configuration: what was typed stays, and the next save is over what there is now
      cdReread: function () {
        var self = this;
        return call("GET", "/api/v1/connections").then(function (r) {
          self.cd.revision = r.revision || ""; self.cd.names = (r.connections || []).map(function (c) { return c.name; });
          self.cd.general = [tr("connections.changed_meanwhile")];
        }).catch(function (e) { self.cd.general = [e.message]; });
      },
    };
  };
})();
