// Signing in (RFC 0005): the login page, the first login of a node that has no accounts, and the dialog that asks for the password
// over a page whose session has ended. An engine is restarted in the course of normal work, so that dialog leaves everything behind
// it as it is. This file holds mixins: app.js calls `window.opentagMixins.<name>(ui)`. `ui` is the little of app.js they need.
(function () {
  "use strict";
  var LOOK_MS = 3000;                   // how often a page that waits for the engine looks again
  var SESSION_MS = 1000;                // how often the dialog looks whether the desktop app has put another session into the tab

  function app() { return Alpine.store("app"); }

  // The form of the login page and of the dialog. `entered(session, me)`: the engine took the name and the password.
  function signInForm(ui, id, entered) {
    var tr = ui.tr, clock = 0;
    return {
      name: "", password: "", reveal: false, error: "", wrong: false, wait: 0, busy: false,
      passwordType: function () { return this.reveal ? "text" : "password"; },
      invalid: function () { return this.wrong ? "true" : null; },
      cannotSubmit: function () { return this.busy || this.wait > 0; },
      submit: function () {
        var self = this;
        if (this.cannotSubmit()) return;
        this.busy = true; this.error = ""; this.wrong = false;
        ui.call("POST", "/api/v1/login", { session: "", body: { name: this.name.trim(), password: this.password } }).then(function (r) {
          return ui.call("GET", "/api/v1/whoami", { session: r.session }).then(function (me) { return entered.call(self, r.session, me); });
        }).catch(function (e) { self.refused(e); }).then(function () { self.busy = false; });
      },
      refused: function (e) {
        this.wrong = e.reason === "wrong_password";
        this.error = this.wrong ? tr("login.wrong") : e.reason === "try_later" ? tr("login.too_many")
          : e.reason === "accounts_unreadable" ? tr("login.unreadable") + " " + e.message : e.status === undefined ? tr("login.no_answer") : e.message;
        if (e.reason === "try_later") this.waitFor(e.retryAfter);
        if (this.wrong) this.$nextTick(function () { var field = document.querySelector("#" + id + " input[name=password]"); if (field) field.select(); });
      },
      waitFor: function (seconds) {
        var self = this, end = Date.now() + seconds * 1000;
        clearInterval(clock);
        this.wait = seconds;
        clock = setInterval(function () {
          self.wait = Math.max(0, Math.ceil((end - Date.now()) / 1000));
          if (!self.wait) { clearInterval(clock); self.error = ""; }
        }, 250);
      },
      stopWaiting: function () { clearInterval(clock); this.wait = 0; },
    };
  }

  window.opentagMixins = window.opentagMixins || {};

  // ---- the login page. The address stays that of the page that was asked for, which opens afterwards.
  window.opentagMixins.login = function (ui) {
    return Object.assign(signInForm(ui, "view-login", function (session, me) {
      ui.writeSession(session);
      ui.enter(me);
      if (me.change_password) window.dispatchEvent(new CustomEvent("opentag:password", { detail: { current: this.password } }));
      ui.entered();
    }), {
      init: function () {
        var self = this;
        this._stop = ui.poll(function () { return self.is("form") ? null : ui.begin(); }, LOOK_MS);
        ui.focusDialog("view-login");
      },
      destroy: function () { this._stop(); this.stopWaiting(); },
      is: function (what) {
        var info = app().info;
        return what === (!info ? "no_answer" : info.problem ? "unreadable" : info.accounts ? "form" : "no_accounts");
      },
      problem: function () { var info = app().info; return (info && info.problem) || ""; },
      tokensArePasswords: function () { var info = app().info; return this.is("form") && info.tokens_are_passwords; },
      // the first login is possible in a browser there, but not here
      elsewhere: function () { var info = app().info; return this.is("no_accounts") && info.first_login === "elsewhere"; },
      pageThere: function () { return "http://localhost" + (location.port ? ":" + location.port : "") + "/ui/"; },
    });
  };

  // ---- the first login: the first account, which is an admin, and the MQTT broker (POST /api/v1/setup)
  window.opentagMixins.setup = function (ui) {
    var tr = ui.tr, broker = (app().setup || {}).mqtt || {};
    return Object.assign(window.opentagMixins.newPassword(ui), {
      name: "", error: "", busy: false,
      host: broker.host || "localhost", port: broker.port || 1883, tls: !!broker.tls,
      username: broker.username || "", brokerPassword: "", prefix: broker.topic_prefix || "",
      brokerPasswordHint: function () { return broker.password_set ? tr("setup.password_kept") : ""; },
      init: function () { ui.focusDialog("view-setup"); },
      // whoever is on this computer may read without an account; the page offers the first login again when it is loaded again
      canSkip: function () { return app().open; },
      skip: function () {
        app().setupSkipped = true;
        if (location.hash === "#/setup") ui.go("tree"); else ui.entered();
      },
      submit: function () {
        var self = this, name = this.name.trim();
        if (this.busy) return;
        this.error = "";
        this.errors = this.passwordErrors(name);
        if (Object.keys(this.errors).length) { this.focusError("view-setup"); return; }
        var mqtt = { host: this.host.trim(), port: parseInt(this.port, 10), tls: !!this.tls, username: this.username.trim(), topic_prefix: this.prefix.trim() };
        if (this.brokerPassword) mqtt.password = this.brokerPassword;
        this.busy = true;
        ui.call("POST", "/api/v1/setup", { session: "", body: { name: name, password: this.password, mqtt: mqtt } }).then(function (r) {
          return ui.call("GET", "/api/v1/whoami", { session: r.session }).then(function (me) {
            ui.writeSession(r.session);
            ui.enter(me);
            ui.entered();
            ui.shellFlash(tr(r.mqtt_restart_needed ? "setup.done_restart" : "setup.done", { name: me.name }), "ok");
          });
        }).catch(function (e) {
          self.errors = self.refusedFields(e) || {};
          if (Object.keys(self.errors).length) self.focusError("view-setup");
          else self.error = e.status === undefined ? tr("login.no_answer") : e.message;
        }).then(function () { self.busy = false; });
      },
    });
  };

  // ---- the session has ended: the event `opentag:signin` of app.js opens this dialog and brings the function that goes on
  window.opentagMixins.signInAgain = function (ui) {
    var tr = ui.tr, goOn = null, look = 0;
    return Object.assign(signInForm(ui, "again", function (session, me) { this.entered(session, me, this.password); }), {
      open: false, was: "", other: false,
      init: function () {
        var self = this;
        window.addEventListener("opentag:signin", function (ev) { goOn = ev.detail; self.show(); });
      },
      show: function () {
        var self = this, ended = ui.readSession();
        Object.assign(this, { open: true, was: app().name, other: false, name: app().name, password: "", reveal: false, error: "", wrong: false });
        ui.cover("again");
        clearInterval(look);
        look = setInterval(function () {
          var session = ui.readSession();
          if (!session || session === ended || self.busy) return;
          ended = session;
          ui.call("GET", "/api/v1/whoami", { session: session }).then(function (me) { self.entered(session, me, ""); }, function () { /* that one has ended too */ });
        }, SESSION_MS);
      },
      isDesktop: function () { return this.was === "desktop"; },
      somebodyElse: function (yes) {
        Object.assign(this, { other: yes, name: yes ? "" : this.was, password: "", error: "", wrong: false });
        this.stopWaiting();
        ui.focusWhenShown("#again input[name=" + (yes ? "username" : "password") + "]");
      },
      entered: function (session, me, password) {
        var self = this;
        if (me.name !== this.was) {                                       // nothing of the other account is left in a new page
          ui.writeSession(session); ui.writeStaged("");
          location.reload();
          return;
        }
        // Somebody chose another password for this account: it needs one of its own first. A page that waits for that already goes on.
        if (me.change_password && !app().changePassword) {
          app().changePassword = true;
          this.hide();
          window.dispatchEvent(new CustomEvent("opentag:password", { detail: {
            current: password, session: session, done: function (now) { self.finish(session, now); }, failed: function () { app().changePassword = false; self.show(); },
          } }));
          return;
        }
        this.hide();
        this.finish(session, me);
      },
      hide: function () {
        clearInterval(look);
        this.stopWaiting();
        this.open = false; this.password = "";
        ui.uncover("again");
      },
      finish: function (session, me) {
        ui.writeSession(session);
        ui.enter(me);                                                     // the role may be another one
        goOn();
      },
    });
  };
})();
