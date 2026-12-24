// The page Users (RFC 0005): the accounts of this node, for an admin. The accounts are a file of the node, not of the project, so a
// change is in force at once and needs no reload. This file is a mixin: app.js calls `window.opentagMixins.users(ui)`. `ui` is the
// little of app.js it needs.
//
// What the engine would refuse is not offered: one's own account (another admin has to do that; one's own password is in the menu at
// the name), the only admin that is enabled, and everything while the accounts cannot be changed here.
(function () {
  "use strict";
  var REFRESH_MS = 10000, ROWS = 200, LOGINS = 1000;
  var ROLES = ["viewer", "operator", "admin"];

  window.opentagMixins = window.opentagMixins || {};

  window.opentagMixins.users = function (ui) {
    var tr = ui.tr, hasText = ui.hasText, call = ui.call;

    function path(name) { return "/api/v1/users/" + ui.enc(name); }
    // why the engine refuses a change; `text` is its own English
    function refusal(reason, text, name) {
      var key = "users.refused_" + reason;
      return hasText(key) ? tr("users.refused_" + reason, { reason: text, name: name }) : text;
    }
    function isEnabledAdmin(u) { return u.enabled && u.role === "admin"; }

    return Object.assign(window.opentagMixins.newPassword(ui), {
      list: null, writable: false, why: "", whyText: "", logins: {}, q: "", loadError: "",
      // the dialog: what it does (`add`, `role`, `password`, `disable`, `enable`, `delete`) and to whom
      dlg: { open: false, what: "", name: "", role: "viewer", change: true, busy: false, error: "" },

      init: function () {
        var self = this;
        ui.routed(this, this.load);
        this._stop = ui.poll(function () { return self.load(); }, REFRESH_MS);
        this.load();
        this.loadLogins();
      },
      destroy: function () { ui.unrouted(this); },

      load: function () {
        var self = this;
        if (!ui.isAdmin()) { this.list = null; this.loadError = ""; this.close(); return Promise.resolve(); }
        return call("GET", "/api/v1/users").then(function (r) {
          self.list = r.users; self.writable = r.writable; self.why = r.reason || ""; self.whyText = r.writable_reason || ""; self.loadError = "";
        }).catch(function (e) { self.loadError = ui.isAdmin() ? e.message : ""; });
      },
      // The accounts do not say when they were used: the audit log does, once an hour for the same account and address.
      loadLogins: function () {
        var self = this;
        if (!ui.isAdmin()) return;
        call("GET", "/api/v1/audit?action=session.login&limit=" + LOGINS).then(function (r) {
          var last = {};
          r.entries.forEach(function (e) { var name = e.target.toLowerCase(); if (!last[name] || last[name] < e.ts) last[name] = e.ts; });
          self.logins = last;
        }).catch(function () { self.logins = {}; });
      },
      lastLogin: function (u) { return this.logins[u.name.toLowerCase()] || ""; },
      lastLoginText: function (u) { var ts = this.lastLogin(u); return ts ? this.ago(ts) : tr("users.no_login"); },

      // --- the table
      found: function () {
        var q = this.q.trim().toLowerCase();
        return (this.list || []).filter(function (u) { return u.name.toLowerCase().indexOf(q) !== -1 || u.role.indexOf(q) === 0; });
      },
      rows: function () { return this.found().slice(0, ROWS); },
      moreRows: function () { return Math.max(0, this.found().length - ROWS); },
      // An admin may become something else while the page is open: the accounts, and a dialog about one, are not for them any more.
      isLoaded: function () { return ui.isAdmin() && this.list !== null; },
      isAsking: function () { return ui.isAdmin() && this.dlg.open; },
      nobody: function () { return this.isLoaded() && !this.list.length; },
      isOwn: function (u) { return u.name === Alpine.store("app").name; },
      // the desktop app is an admin without an account: there may be none among the accounts, and then the first change makes one
      noAdmin: function () { return this.isLoaded() && !this.list.some(isEnabledAdmin); },
      isLastAdmin: function (u) { return isEnabledAdmin(u) && this.list.filter(isEnabledAdmin).length === 1; },
      can: function (what, u) {
        if (!this.writable) return false;
        if (what === "add") return true;
        if (this.isOwn(u)) return false;
        if (this.noAdmin()) return what === "role" ? u.enabled : what === "enable" && u.role === "admin";
        if (what === "password") return true;
        return !this.isLastAdmin(u) && (what === "enable" ? !u.enabled : what === "disable" ? u.enabled : true);
      },
      rowNote: function (u) {
        return this.isOwn(u) ? tr("users.own_note") : this.isLastAdmin(u) ? tr("users.last_admin_note") : "";
      },
      roleText: function (role) { return tr("users.role_" + role); },
      stateBadge: function (u) { return "badge state-" + (u.enabled ? "ok" : "disabled"); },
      enabledText: function (u) { return tr(u.enabled ? "users.enabled" : "users.disabled"); },
      blockedText: function () {
        if (!this.isLoaded() || this.writable) return "";
        return refusal(this.why, this.whyText);
      },
      inPair: function () { return !!Alpine.store("app").pair; },

      // --- the dialog
      is: function (what) { return what.split(" ").indexOf(this.dlg.what) !== -1; },
      ask: function (what, u) {
        var role = u ? u.role : "viewer";
        this.dlg = { open: true, what: what, name: u ? u.name : "", role: this.noAdmin() ? "admin" : role, change: true, busy: false, error: "" };
        this.password = ""; this.again = ""; this.reveal = false; this.errors = {};
        ui.focusDialog("users-dlg");
      },
      close: function () { this.dlg.open = false; this.password = ""; this.again = ""; },
      title: function () { return this.dlg.what ? tr("users.title_" + this.dlg.what, { name: this.dlg.name }) : ""; },
      buttonText: function () { return this.dlg.what ? tr("users.do_" + this.dlg.what) : ""; },
      effectText: function () { return this.dlg.what ? tr("users.effect_" + this.dlg.what, { name: this.dlg.name }) : ""; },
      roles: function () { return this.noAdmin() ? ["admin"] : ROLES; },
      allRoles: function () { return ROLES; },
      isDanger: function () { return this.is("disable delete"); },
      submit: function () {
        var self = this, d = this.dlg, name = d.name.trim(), send;
        if (d.busy) return;
        d.error = "";
        this.errors = this.is("add password") ? this.passwordErrors(name) : {};
        if (Object.keys(this.errors).length) { this.focusError("users-dlg"); return; }
        if (d.what === "add") send = ["POST", "/api/v1/users", { name: name, role: d.role, password: this.password, change_password: d.change }];
        else if (d.what === "delete") send = ["DELETE", path(name)];
        else send = ["PATCH", path(name), d.what === "role" ? { role: d.role } : d.what === "password" ? { password: this.password, change_password: d.change } : { enabled: d.what === "enable" }];
        d.busy = true;
        call(send[0], send[1], { body: send[2] }).then(function () {
          self.close();
          ui.shellFlash(tr("users.done_" + d.what, { name: name }), "ok");
        }).catch(function (e) { self.refused(e, name); }).then(function () { d.busy = false; return self.load(); });
      },
      // Somebody else changed the accounts meanwhile, or their file or the audit log cannot be written.
      refused: function (e, name) {
        this.errors = this.refusedFields(e) || (e.reason === "name_taken" ? { name: refusal(e.reason, e.message, name) } : {});
        if (Object.keys(this.errors).length) this.focusError("users-dlg");
        else this.dlg.error = e.status === undefined ? tr("login.no_answer") : refusal(e.reason, e.message, name);
      },
    });
  };
})();
