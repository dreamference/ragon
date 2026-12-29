// The Account page (AUTH §12, §14.4) on the official Admin REST API (/api/admin/v1).
// Every value from the service is put in with textContent.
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
    return (why.code === "accounts_unavailable" && relayText(body.error.reason)) || text;
  }
  var TOKEN = "ragon.account.token";
  var REFRESH = "ragon.account.refresh";
  var V1 = "/api/admin/v1";
  var TEXT = {
    signInPrompt: t("access.js.signInPrompt", "Sign in with your Ragon account."),
    signInFailed: t("access.js.signInFailed", "Sign in failed."),
    passwordChanged: t("access.js.passwordChanged", "Password changed."),
    confirmUsername: t("access.js.typeUsername", "Type your username to confirm."),
    pairingStarted: t("access.js.pairingStarted", "Pairing started."),
    unknownMachine: t("access.js.unknownMachine", "Unknown machine"),
    sessionClient: t("access.js.sessionClient", "session"),
    revokeNoList: t("access.js.revokeNoList", "No active sessions were listed. Revoking all sessions will end every active session on your account, including this browser if signed in with a session."),
    revokeIncludesCurrentOne: t("access.js.revokeIncludesCurrentOne", "This signs out 1 active session, including this browser. You will need to sign in again here.")
  };
  var $ = function (id) { return document.getElementById(id); };
  var me = null;
  var primaryNode = null;
  var currentSessions = [];

  function say(text, bad) {
    var s = $("status");
    s.textContent = text || "";
    s.className = bad ? "error" : "";
  }

  // Why the server's relay to the accounts service refused (error.reason), in the page's language.
  function relayText(reason) {
    return reason === "unreachable" ? t("access.js.relayUnreachable", "authentication server unreachable")
      : reason === "bad_address" ? t("access.js.relayBadAddress", "The accounts service address is not a plain http URL.")
      : reason === "too_large" ? t("access.js.relayTooLarge", "The request is too large.")
      : reason === "not_passed_on" ? t("access.js.relayNotPassedOn", "The request could not be passed on.")
      : reason === "timeout" ? t("access.js.relayTimeout", "The accounts service did not answer in time.")
      : reason === "unreadable" ? t("access.js.relayUnreadable", "The accounts service's answer could not be read.")
      : "";
  }

  var tabs = window.ragonDeviceSession;
  // Changes the stored account as one step with the other tabs' writes (device-session.js).
  function exclusive(run) {
    return tabs.exclusive(run).catch(function (error) {
      console.warn("sign-in:", error && error.message);
      throw new Error(t("access.js.requestFailedPlain", "Request failed."));
    });
  }
  // Ends the sign-ins `ids`, which this browser held when the person asked, and no newer one.
  function forget(ids) {
    return exclusive(function () { tabs.end(ids); });
  }

  function bearer(token) {
    return { Authorization: "Bearer " + (token || "") };
  }

  function parseJson(text) {
    try { return text ? JSON.parse(text) : null; } catch (e) { return null; }
  }

  function uuid4() {
    if (window.crypto && crypto.randomUUID) return crypto.randomUUID();
    var bytes = new Uint8Array(16);
    crypto.getRandomValues(bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    var hex = Array.from(bytes, function (b) { return ("0" + b.toString(16)).slice(-2); }).join("");
    return hex.slice(0, 8) + "-" + hex.slice(8, 12) + "-" + hex.slice(12, 16) + "-" + hex.slice(16, 20) + "-" + hex.slice(20);
  }

  async function api(method, path, body, extraHeaders) {
    await tabs.access();
    var token = localStorage.getItem(TOKEN), headers = bearer(token);
    if (extraHeaders) {
      Object.keys(extraHeaders).forEach(function (k) { headers[k] = extraHeaders[k]; });
    }
    var init = { method: method, headers: headers };
    if (body !== undefined) {
      headers["Content-Type"] = "application/json";
      init.body = JSON.stringify(body);
    }
    return fetch(path, init).then(function (r) {
      return r.text().then(function (raw) {
        var data = parseJson(raw);
        if (!r.ok) {
          // A reason the reader can act on reads in the page's language; the service's own words go to
          // the console only, never onto the page.
          var error = data && data.error;
          var code = error && typeof error === "object" ? error.code : error;
          var detail = error && typeof error === "object" ? (error.message || error.code) : error;
          if (detail) console.warn("Ragon account API " + r.status + ": " + detail);
          // Compare the code as a plain string: a code such as "toString" must not reach an object's
          // inherited members.
          var relay = code === "accounts_unavailable" ? relayText(error.reason) : "";
          var text = relay || (code === "invalid_password" ? t("access.js.currentPasswordWrong", "The current password is wrong.")
            : code === "last_admin" ? t("access.js.lastAdmin", "This is the last admin account. Make another account an admin first.")
            : path === V1 + "/account/password" && code === "invalid_request"
              ? t("access.js.passwordRule", "Fill in both passwords; the new one may be at most 256 characters.")
              : t("access.js.requestFailed", "Request failed ({status}).", { status: r.status }));
          var err = new Error(text);
          err.status = r.status;
          err.code = data && data.error && data.error.code;
          err.token = token;
          throw err;
        }
        return data;
      });
    });
  }

  async function probeMe() {
    await tabs.access();
    var token = localStorage.getItem(TOKEN);
    // No stored token means signed out: do not ask the server (a 401 would be logged as a failed request).
    if (!token) return Promise.resolve({ signedIn: false, profile: null });
    return fetch(V1 + "/account", { method: "GET", headers: bearer(token) }).then(function (r) {
      return r.text().then(function (raw) {
        var data = parseJson(raw);
        if (r.status === 401) {
          return { signedIn: false, profile: null, token: token };
        }
        if (!r.ok) {
          var error = data && data.error;
          var detail = (data && data.error_description) || (error && typeof error === "object" ? (error.message || error.code) : error);
          if (detail) console.warn("Ragon account API " + r.status + ": " + detail);
          var relay = error && typeof error === "object" && error.code === "accounts_unavailable" ? relayText(error.reason) : "";
          var err = new Error(relay || t("access.js.requestFailed", "Request failed ({status}).", { status: r.status }));
          err.status = r.status;
          throw err;
        }
        return { signedIn: true, profile: data };
      });
    });
  }

  function unpackEntry(entry) {
    if (!entry || !Array.isArray(entry.attributes)) return entry || {};
    var obj = { id: entry.id };
    entry.attributes.forEach(function (a) { obj[a.key] = a.value; });
    return obj;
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
  function when(val) {
    if (!val) return "";
    var date = new Date(typeof val === "number" ? val * 1000 : val);
    if (isNaN(date.getTime())) return String(val);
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
    currentSessions = list(data, "sessions").filter(function (s) { return !s.chat_kind; });
    fill("sessions", currentSessions.map(function (s) {
      var tr = document.createElement("tr");
      cell(tr, s.machine || "");
      cell(tr, s.current ? t("access.js.thisBrowser", "{client} (this browser)", { client: s.client_id || "" }) : (s.client_id || ""));
      cell(tr, when(s.last_use || s.lastUse));
      var td = document.createElement("td");
      td.appendChild(button(t("access.js.revoke", "Revoke"), function () {
        return api("DELETE", V1 + "/account/sessions/" + encodeURIComponent(s.id), undefined, {
          "Admin-Confirm-Target": String(s.id)
        });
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
        summary.textContent = TEXT.revokeNoList;
      } else if (hasCurrent && currentSessions.length === 1) {
        summary.textContent = TEXT.revokeIncludesCurrentOne;
      } else if (hasCurrent) {
        summary.textContent = t("access.js.revokeIncludesCurrentMany", "This signs out all {count} active sessions, including this browser. You will need to sign in again here.", { count: currentSessions.length });
      } else {
        summary.textContent = t("access.js.revokeExcludesCurrentMany", "This signs out all {count} active sessions. This browser is not using one of the listed sessions.", { count: currentSessions.length });
      }
    }
    fill("revoke-all-list", currentSessions.map(function (s) {
      var li = document.createElement("li");
      var label = (s.machine || TEXT.unknownMachine) + " · " + (s.client_id || TEXT.sessionClient);
      if (s.current) label = t("access.js.thisBrowser", "{client} (this browser)", { client: label });
      if (s.last_use) label += " · " + when(s.last_use);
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
      var revoke = button(t("access.js.revoke", "Revoke"), function () {
        // A browser folds a path segment of `.` or `..` away, so those two names travel as `~1` and `~2`.
        var seg = k.name === "." ? "~1" : k.name === ".." ? "~2" : encodeURIComponent(k.name);
        return api("DELETE", V1 + "/account/keys/" + seg, undefined, {
          "Admin-Confirm-Target": String(k.name)
        });
      }, "danger-button");
      td.appendChild(revoke);
      tr.appendChild(td);
      return tr;
    }));
  }

  function showBindings(data) {
    fill("bindings", list(data, "bindings").map(function (b) {
      var tr = document.createElement("tr");
      // The accounts service lists `chat_kind` and `chat_identity` (accounts_bindings.py `list`).
      cell(tr, b.chat_kind || b.kind || "");
      cell(tr, b.label || b.chat_identity || b.chat || b.id || "");
      var td = document.createElement("td");
      td.appendChild(button(t("access.js.remove", "Remove"), function () {
        return api("DELETE", V1 + "/account/bindings/" + encodeURIComponent(b.id), undefined, {
          "Admin-Confirm-Target": String(b.id)
        });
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
      if (e.status !== 404 && e.status !== 405 && e.status !== 501 && e.status !== 503) throw e;
      show(null);
    });
  }

  // `token` is the one that was refused: a sign-in another tab made since stays.
  function showSignedOut(token) {
    me = null;
    currentSessions = [];
    closeRevokeAllDialog();
    exclusive(function () { if (localStorage.getItem(TOKEN) === token) localStorage.removeItem(TOKEN); })
      .catch(function (error) { say(error.message, true); });
    $("signed-in").hidden = true;
    $("signin").hidden = false;
    say(TEXT.signInPrompt, false);
  }

  function refresh() {
    return probeMe().then(function (probe) {
      if (!probe.signedIn) {
        showSignedOut(probe.token);
        return null;
      }
      var profile = probe.profile;
      var entry = profile && Array.isArray(profile.items) && profile.items[0] ? unpackEntry(profile.items[0]) : {};
      me = Object.assign({}, entry, profile);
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
        jobs.push(optional(V1 + "/session", function (sess) {
          primaryNode = sess && sess.primary;
          if (!primaryNode) { showUsers(null); return null; }
          return optional(V1 + "/nodes/" + encodeURIComponent(primaryNode) + "/accounts", showUsers);
        }));
      }
      return Promise.all(jobs);
    }).catch(function (e) {
      if (e && e.status === 401) {
        showSignedOut(e.token);
      } else {
        say(e ? e.message : t("access.js.requestFailedPlain", "Request failed."), true);
      }
    });
  }

  function showKeyOnce(result) {
    var once = result && result.once;
    var key = (once && once.key) || (result && (result.key || result.api_key || result.secret)) || "";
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
    var grant = { grant_type: "password", username: $("username").value, password: $("password").value };
    // An invited or reset account must choose its new password in the same request (AUTH 5.4).
    if (!$("new-password-row").hidden) grant.new_password = $("new-password").value;
    var then = tabs.submitted();
    fetch(V1 + "/account/token", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(grant)
    }).then(function (r) {
      // No JSON (or a JSON null) reads as a refusal in the page's language, never as a parser's message.
      return r.json().catch(function () { return null; }).then(function (d) { return { ok: r.ok, data: d }; });
    }).then(function (r) {
      $("password").value = "";
      if (!r.ok && refused(r.data).code === "password_change_required") {
        $("new-password-row").hidden = false;
        say(t("access.js.newPasswordNeeded", "Choose a new password to sign in."), true);
        return null;
      }
      $("new-password").value = "";
      if (!r.ok || !r.data || !r.data.access_token) {
        say(refusal(r.data, t("access.js.signInFailed", "Sign in failed.")), true);
        return null;
      }
      return exclusive(function () {
        // Another tab signed in, or a sign-out was clicked, after this was sent: that one stands.
        if (!tabs.replaces(then, ["account"])) return false;
        localStorage.setItem(TOKEN, r.data.access_token);
        if (r.data.refresh_token) localStorage.setItem(REFRESH, r.data.refresh_token);
        else localStorage.removeItem(REFRESH);
        return true;
      }).then(function (written) {
        return written ? null : tabs.discard(r.data).catch(function () {});
      }).then(refresh);
    }).catch(function (e) { say(e.message, true); });
  });

  $("signout").addEventListener("click", function () {
    var was = tabs.held(), refresh_token = localStorage.getItem(REFRESH), device = tabs.active();
    var session = null;
    try { session = JSON.parse(localStorage.getItem("ragon.session")); } catch (e) { /* none */ }
    // The node first: it may hold this sign-in, and says when it does not.
    var hands = session && (device || was.account === was.session);
    tabs.signOut(hands ? was.session : was.account, function () {
      return (hands ? tabs.leave(session) : Promise.resolve()).then(function () {
        if (device || !refresh_token) return null;
        return fetch(V1 + "/account:sign-out", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ token: refresh_token })
        }).then(function (response) {
          // A refusal or an unreachable service did not end the session: say so, keep the page signed in.
          if (!response.ok) throw new Error();
        });
      });
    }).then(function () { return forget([was.account]); }).then(function () {
      if (device) location.replace("/"); else location.reload();
    }).catch(function (error) { say(error.message || t("access.js.requestFailedPlain", "Request failed."), true); });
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
      api("DELETE", V1 + "/account/sessions", undefined, { "Admin-Confirm-Target": (me && me.username) || "sessions" }).then(function () {
        // This browser's refresh token was revoked with the others: keep no dead credential.
        localStorage.removeItem(REFRESH);
        return refresh();
      }, function (e) { say(e.message, true); });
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

  // Only Signal asks for the password again; a company-only account leaves the field empty.
  $("pair-kind").addEventListener("change", function () {
    $("pair-password-row").hidden = $("pair-kind").value !== "signal";
  });

  $("pair-phone").addEventListener("click", function () {
    var request = { kind: $("pair-kind").value };
    if (request.kind === "signal" && $("pair-password").value) request.password = $("pair-password").value;
    $("pair-password").value = "";
    api("POST", V1 + "/account/bindings", request).then(function (r) {
      var code = (r && r.once && r.once.code) || (r && (r.code || r.pairing_code));
      $("pairing-code").textContent = code ? t("access.js.pairingCode", "Send this code to the bot from your phone: {code}", { code: code }) : TEXT.pairingStarted;
      return refresh();
    }).catch(function (e) { say(e.message, true); });
  });

  $("password-form").addEventListener("submit", function (ev) {
    ev.preventDefault();
    api("POST", V1 + "/account/password", { current: $("pw-current").value, "new": $("pw-new").value }).then(function () {
      $("pw-current").value = "";
      $("pw-new").value = "";
      say(TEXT.passwordChanged);
    }, function (e) { say(e.message, true); });
  });

  $("delete-form").addEventListener("submit", function (ev) {
    ev.preventDefault();
    if (!me || $("delete-confirm").value !== me.username) {
      say(TEXT.confirmUsername, true);
      return;
    }
    var was = tabs.held();
    api("DELETE", V1 + "/account", undefined, {
      "Admin-Confirm-Target": me.username
    }).then(function () {
      return forget([was.account]).then(function () { location.reload(); });
    }).catch(function (e) { say(e.message, true); });
  });

  refresh();
})();
