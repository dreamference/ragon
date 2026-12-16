// The Account page (AUTH §12, §14.4). Every value from the service is put in with textContent.
(function () {
  "use strict";
  var I18N = {};
  try { I18N = JSON.parse(document.getElementById("ragon-i18n").textContent || "{}"); } catch (e) { I18N = {}; }
  // The text for a key in the page's language (the server's data block), else the English given.
  var t = function (key, english, values) {
    var out = I18N[key] || english;
    Object.keys(values || {}).forEach(function (name) { out = out.split("{" + name + "}").join(values[name]); });
    return out;
  };
  // A refusal in the page's language. Only the page's own text reaches the reader: the service's code and
  // words go to the console, where an unexpected failure can still be diagnosed.
  function refused(body) {
    // Two shapes arrive: the OAuth one ({error: code, error_description}) and the API one
    // ({error: {code, message}}) that the accounts service answers device approvals with.
    var error = body ? body.error : undefined;
    var nested = error && typeof error === "object";
    var code = nested ? error.code : error;
    var words = nested ? error.message : body && body.error_description;
    return { code: typeof code === "string" ? code : "", words: typeof words === "string" ? words : "" };
  }
  function refusal(body, text) {
    var why = refused(body);
    if (why.code || why.words) console.warn("refused:", why.code, why.words);
    return text;
  }
  var TOKEN = "ragon.account.token";
  var REFRESH = "ragon.account.refresh";
  var V1 = "/api/admin/v1";
  var $ = function (id) { return document.getElementById(id); };
  var me = null;
  var currentSessions = [];

  function say(text, bad) {
    var s = $("status");
    s.textContent = text || "";
    s.className = bad ? "error" : "";
  }

  function authHeaders() {
    return { Authorization: "Bearer " + (localStorage.getItem(TOKEN) || "") };
  }

  function parseJson(text) {
    try { return text ? JSON.parse(text) : null; } catch (e) { return null; }
  }

  // A refused Account request reads as the page's sentence with its status only. The service's own
  // words (English, possibly internal) go to the console for whoever diagnoses it, never on the page.
  function requestError(status, data) {
    var why = refused(data);
    if (why.code || why.words) console.warn("refused:", status, why.code, why.words);
    var err = new Error(t("access.js.requestFailed", "Request failed ({status}).", { status: status }));
    err.status = status;
    err.code = why.code;
    return err;
  }

  function api(method, path, body, confirmTarget) {
    var headers = authHeaders();
    if (confirmTarget !== undefined) headers["Admin-Confirm-Target"] = String(confirmTarget);
    var init = { method: method, headers: headers };
    if (body !== undefined) {
      headers["Content-Type"] = "application/json";
      init.body = JSON.stringify(body);
    }
    return fetch(path, init).then(function (r) {
      return r.text().then(function (raw) {
        var data = parseJson(raw);
        if (!r.ok) throw requestError(r.status, data);
        return data;
      });
    });
  }

  function unpackEntry(entry) {
    if (!entry || !Array.isArray(entry.attributes)) return entry || {};
    var row = { id: entry.id };
    entry.attributes.forEach(function (attr) { row[attr.key] = attr.value; });
    return row;
  }

  function list(data, name) {
    if (!data) return [];
    if (Array.isArray(data)) return data;
    if (Array.isArray(data[name])) return data[name];
    if (Array.isArray(data.items)) return data.items.map(unpackEntry);
    return [];
  }

  function cell(row, value) {
    var td = document.createElement("td");
    td.textContent = value === undefined || value === null ? "" : String(value);
    row.appendChild(td);
    return td;
  }

  // In the page's language (the server chose it and set <html lang>), in this browser's time zone.
  function when(value) {
    if (!value) return "";
    var date = new Date(typeof value === "number" ? value * 1000 : value);
    if (isNaN(date.getTime())) return String(value);
    try { return date.toLocaleString(document.documentElement.lang || undefined); } catch (e) { return date.toLocaleString(); }
  }

  function button(label, action, className) {
    var b = document.createElement("button");
    b.type = "button";
    if (className) b.className = className;
    b.textContent = label;
    b.addEventListener("click", function () {
      Promise.resolve(action()).then(refresh, function (e) { say(e.message, true); });
    });
    return b;
  }

  function fill(id, rows) {
    var body = $(id);
    if (!body) return;
    while (body.firstChild) body.removeChild(body.firstChild);
    rows.forEach(function (r) { body.appendChild(r); });
  }

  function showIdentity() {
    var rows = [[t("access.js.username", "Username"), me.username], [t("access.js.email", "Email"), me.email], [t("access.js.role", "Role"), me.role], [t("access.js.node", "Node"), me.primary_name]];
    fill("identity-rows", rows.map(function (pair) {
      var tr = document.createElement("tr");
      var th = document.createElement("th");
      th.textContent = pair[0];
      tr.appendChild(th);
      cell(tr, pair[1]);
      return tr;
    }));
  }

  function showSessions(data) {
    currentSessions = list(data, "sessions");
    fill("sessions", currentSessions.map(function (s) {
      var tr = document.createElement("tr");
      cell(tr, s.machine || "");
      cell(tr, s.current ? t("access.js.thisBrowser", "{client} (this browser)", { client: s.client_id || "" }) : (s.client_id || ""));
      cell(tr, when(s.last_use || s.lastUse));
      var td = document.createElement("td");
      td.appendChild(button(t("access.js.revoke", "Revoke"), function () {
        return api("DELETE", V1 + "/account/sessions/" + encodeURIComponent(s.id), undefined, s.id);
      }, "danger-button"));
      tr.appendChild(td);
      return tr;
    }));
  }

  function closeRevokeAllDialog() {
    var dialog = $("revoke-all-dialog");
    if (!dialog) return;
    if (dialog.open && typeof dialog.close === "function") dialog.close();
    dialog.removeAttribute("open");
    dialog.hidden = true;
  }

  function openRevokeAllDialog() {
    var dialog = $("revoke-all-dialog");
    if (!dialog) return;
    var summary = $("revoke-all-summary");
    var hasCurrent = currentSessions.some(function (s) { return Boolean(s.current); });
    if (summary) {
      if (currentSessions.length === 0) {
        summary.textContent = t("access.js.revokeNoList", "No active sessions were listed. Revoking all sessions will end every active session on your account, including this browser if signed in with a session.");
      } else if (hasCurrent && currentSessions.length === 1) {
        summary.textContent = t("access.js.revokeIncludesCurrentOne", "This signs out 1 active session, including this browser. You will need to sign in again here.");
      } else if (hasCurrent) {
        summary.textContent = t("access.js.revokeIncludesCurrent", "This signs out all {count} active sessions, including this browser. You will need to sign in again here.", { count: String(currentSessions.length) });
      } else {
        summary.textContent = t("access.js.revokeExcludesCurrent", "This signs out all {count} active sessions. This browser is not using one of the listed sessions.", { count: String(currentSessions.length) });
      }
    }
    fill("revoke-all-list", currentSessions.map(function (s) {
      var li = document.createElement("li");
      var label = (s.machine || t("access.js.unknownMachine", "Unknown machine")) + " · " + (s.client_id || t("access.js.sessionClient", "session"));
      if (s.current) label = t("access.js.thisBrowser", "{client} (this browser)", { client: label });
      if (s.last_use || s.lastUse) label += " · " + when(s.last_use || s.lastUse);
      li.textContent = label;
      return li;
    }));
    dialog.hidden = false;
    if (typeof dialog.showModal === "function") dialog.showModal();
    else dialog.setAttribute("open", "");
  }

  function showKeys(data) {
    fill("keys", list(data, "keys").map(function (k) {
      var tr = document.createElement("tr");
      cell(tr, k.name);
      cell(tr, when(k.created || k.createdAt));
      cell(tr, when(k.last_use || k.lastUse));
      var td = document.createElement("td");
      td.appendChild(button(t("access.js.revoke", "Revoke"), function () {
        return api("DELETE", V1 + "/account/keys/" + encodeURIComponent(k.name), undefined, k.name);
      }, "danger-button"));
      tr.appendChild(td);
      return tr;
    }));
  }

  function showBindings(data) {
    fill("bindings", list(data, "bindings").map(function (b) {
      var tr = document.createElement("tr");
      cell(tr, b.kind || "");
      cell(tr, b.label || b.chat || b.id || "");
      var td = document.createElement("td");
      td.appendChild(button(t("access.js.remove", "Remove"), function () {
        return api("DELETE", V1 + "/account/bindings/" + encodeURIComponent(b.id), undefined, b.id);
      }, "danger-button"));
      tr.appendChild(td);
      return tr;
    }));
  }

  function showUsage(data) {
    fill("usage", list(data, "usage").map(function (u) {
      var tr = document.createElement("tr");
      cell(tr, u.day || u.key || "");
      cell(tr, u.username || (me && me.username) || "");
      cell(tr, u.requests === undefined ? (u.sessions || 0) : u.requests);
      cell(tr, (u.input_tokens || 0) + (u.output_tokens || 0) || u.tokens || 0);
      return tr;
    }));
  }

  // Changing or removing another person happens in Admin > Accounts, which asks for the
  // admin's password again and names the person on its buttons; this list only shows them.
  function showUsers(data) {
    fill("users", list(data, "users").map(function (u) {
      var tr = document.createElement("tr");
      cell(tr, u.service ? t("access.js.service", "{user} (service)", { user: u.username }) : u.username);
      cell(tr, u.role);
      return tr;
    }));
  }

  function optional(path, show) {
    return api("GET", path).then(show, function (e) {
      if (e.status !== 404 && e.status !== 405 && e.status !== 501) throw e;
      show(null);
    });
  }

  function showSignedOut() {
    me = null;
    currentSessions = [];
    closeRevokeAllDialog();
    localStorage.removeItem(TOKEN);
    $("signed-in").hidden = true;
    $("signin").hidden = false;
    say(t("access.js.signInPrompt", "Sign in with your Ragon account."), false);
  }

  function refresh() {
    return fetch(V1 + "/account", { method: "GET", headers: authHeaders() }).then(function (response) {
      if (response.status === 401) return null;
      return response.text().then(function (raw) {
        var data = parseJson(raw);
        if (!response.ok || !data) throw requestError(response.status, data);
        return data;
      });
    }).then(function (profile) {
      if (profile === null) { showSignedOut(); return; }
      var entry = Array.isArray(profile.items) && profile.items[0];
      me = Object.assign({}, unpackEntry(entry), profile);
      $("signin").hidden = true;
      $("signed-in").hidden = false;
      $("admin").hidden = me.role !== "admin";
      showIdentity();
      say("");
      var jobs = [
        optional(V1 + "/account/sessions", showSessions),
        api("GET", V1 + "/account/keys").then(showKeys),
        optional(V1 + "/account/bindings", showBindings),
        optional(V1 + "/account/usage", showUsage)
      ];
      if (me.role === "admin") {
        jobs.push(optional(V1 + "/session", function (session) {
          if (!session || !session.primary) { showUsers(null); return; }
          return optional(V1 + "/nodes/" + encodeURIComponent(session.primary) + "/accounts", showUsers);
        }));
      }
      return Promise.all(jobs);
    }).catch(function (e) {
      if (e && e.status === 401) {
        showSignedOut();
      } else {
        say(e ? e.message : "Request failed.", true);
      }
    });
  }

  function showKeyOnce(result) {
    var key = result && ((result.once && result.once.key) || result.key || result.api_key || result.secret) || "";
    var node = (me.primary_name || "node") + ".local";
    $("key-value").textContent = key;
    $("snippet-config").textContent =
      'model_provider = "ragon"\n[model_providers.ragon]\nname = "Ragon"\nbase_url = "https://' + node +
      ':8000/v1"\nwire_api = "responses"\nenv_key = "RAGON_API_KEY"';
    $("snippet-env").textContent =
      "export OPENAI_BASE_URL=https://" + node + ":8000/v1\nexport OPENAI_API_KEY=" + key;
    $("snippet-ca").textContent =
      "export SSL_CERT_FILE=<the node's CA file>\nexport REQUESTS_CA_BUNDLE=<the node's CA file>\nexport NODE_EXTRA_CA_CERTS=<the node's CA file>";
    $("key-once").hidden = false;
  }

  $("signin").addEventListener("submit", function (ev) {
    ev.preventDefault();
    fetch(V1 + "/account/token", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ grant_type: "password", username: $("username").value, password: $("password").value })
    }).then(function (r) {
      // No JSON (or a JSON null) reads as a refusal in the page's language, never as a parser's message.
      return r.json().catch(function () { return null; }).then(function (d) { return { ok: r.ok, data: d }; });
    }).then(function (r) {
      $("password").value = "";
      if (!r.ok || !r.data || !r.data.access_token) {
        say(refusal(r.data, t("access.js.signInFailed", "Sign in failed.")), true);
        return null;
      }
      localStorage.setItem(TOKEN, r.data.access_token);
      if (r.data.refresh_token) localStorage.setItem(REFRESH, r.data.refresh_token);
      return refresh();
    }).catch(function (e) { say(e.message, true); });
  });

  $("signout").addEventListener("click", function () {
    var refresh_token = localStorage.getItem(REFRESH);
    var done = function () {
      localStorage.removeItem(TOKEN);
      localStorage.removeItem(REFRESH);
      location.reload();
    };
    if (!refresh_token) return done();
    fetch(V1 + "/account:sign-out", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ token: refresh_token })
    }).then(done, done);
  });

  $("revoke-all").addEventListener("click", function () {
    openRevokeAllDialog();
  });

  if ($("revoke-all-cancel")) {
    $("revoke-all-cancel").addEventListener("click", function () {
      closeRevokeAllDialog();
      if ($("revoke-all") && typeof $("revoke-all").focus === "function") $("revoke-all").focus();
    });
  }

  if ($("revoke-all-dialog")) {
    $("revoke-all-dialog").addEventListener("cancel", function (ev) {
      ev.preventDefault();
      closeRevokeAllDialog();
    });
  }

  if ($("revoke-all-confirm")) {
    $("revoke-all-confirm").addEventListener("click", function () {
      closeRevokeAllDialog();
      api("DELETE", V1 + "/account/sessions", undefined, me.username).then(refresh, function (e) { say(e.message, true); });
    });
  }

  $("new-key").addEventListener("submit", function (ev) {
    ev.preventDefault();
    var name = $("key-name").value.trim();
    api("POST", V1 + "/account/keys", { name: name }).then(function (result) {
      showKeyOnce(result);
      $("key-name").value = "";
      return refresh();
    }).catch(function (e) { say(e.message, true); });
  });

  $("pair-phone").addEventListener("click", function () {
    api("POST", V1 + "/account/bindings", {}).then(function (r) {
      var code = r && ((r.once && r.once.code) || r.code || r.pairing_code);
      $("pairing-code").textContent = code ? t("access.js.pairingCode", "Send this code to the bot from your phone: {code}", { code: code }) : t("access.js.pairingStarted", "Pairing started.");
      return refresh();
    }).catch(function (e) { say(e.message, true); });
  });

  $("password-form").addEventListener("submit", function (ev) {
    ev.preventDefault();
    api("POST", V1 + "/account/password", { current: $("pw-current").value, "new": $("pw-new").value }).then(function () {
      $("pw-current").value = "";
      $("pw-new").value = "";
      say(t("access.js.passwordChanged", "Password changed."));
    }, function (e) { say(e.message, true); });
  });

  $("delete-form").addEventListener("submit", function (ev) {
    ev.preventDefault();
    if (!me || $("delete-confirm").value !== me.username) {
      say(t("access.js.typeUsername", "Type your username to confirm."), true);
      return;
    }
    api("DELETE", V1 + "/account", undefined, me.username).then(function () {
      localStorage.removeItem(TOKEN);
      localStorage.removeItem(REFRESH);
      location.reload();
    }, function (e) { say(e.message, true); });
  });

  refresh();
})();
