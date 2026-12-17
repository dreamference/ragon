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
    return text;
  }
  var TOKEN = "ragon.account.token";
  var REFRESH = "ragon.account.refresh";
  var V1 = "/api/admin/v1";
  var $ = function (id) { return document.getElementById(id); };
  var me = null;
  var primaryNode = null;

  function say(text, bad) {
    var s = $("status");
    s.textContent = text || "";
    s.className = bad ? "error" : "";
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

  function api(method, path, body, extraHeaders) {
    var headers = { Authorization: "Bearer " + (localStorage.getItem(TOKEN) || "") };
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
        var data = null;
        try { data = raw ? JSON.parse(raw) : null; } catch (e) { data = null; }
        if (!r.ok) {
          // A reason the reader can act on reads in the page's language; the service's own words go to
          // the console only, never onto the page.
          var error = data && data.error;
          var code = error && typeof error === "object" ? error.code : error;
          var detail = error && typeof error === "object" ? (error.message || error.code) : error;
          if (detail) console.warn("Ragon account API " + r.status + ": " + detail);
          // Compare the code as a plain string: a code such as "toString" must not reach an object's
          // inherited members.
          var text = code === "invalid_password" ? t("access.js.currentPasswordWrong", "The current password is wrong.")
            : code === "last_admin" ? t("access.js.lastAdmin", "This is the last admin account. Make another account an admin first.")
            : path === V1 + "/account/password" && code === "invalid_request"
              ? t("access.js.passwordRule", "Fill in both passwords; the new one may be at most 256 characters.")
              : t("access.js.requestFailed", "Request failed ({status}).", { status: r.status });
          var err = new Error(text);
          err.status = r.status;
          err.code = data && data.error && data.error.code;
          throw err;
        }
        return data;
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
    fill("sessions", list(data, "sessions").map(function (s) {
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

  function showKeys(data) {
    fill("keys", list(data, "keys").map(function (k) {
      var tr = document.createElement("tr");
      cell(tr, k.name);
      cell(tr, when(k.created || k.createdAt));
      cell(tr, when(k.last_use || k.lastUse));
      var td = document.createElement("td");
      td.appendChild(button(t("access.js.revoke", "Revoke"), function () {
        return api("DELETE", V1 + "/account/keys/" + encodeURIComponent(k.name), undefined, {
          "Admin-Confirm-Target": String(k.name)
        });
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

  function adminAccountCommand(suffix, actionId, username) {
    if (!primaryNode) return Promise.reject(new Error("Primary node unavailable."));
    var body = {
      name: username,
      confirm: { action: actionId, nodeId: primaryNode, target: username }
    };
    return api("POST", V1 + "/nodes/" + encodeURIComponent(primaryNode) + "/accounts" + suffix, body, {
      "Idempotency-Key": uuid4()
    });
  }

  function showUsers(data) {
    fill("users", list(data, "users").map(function (u) {
      var tr = document.createElement("tr");
      cell(tr, u.service ? t("access.js.service", "{user} (service)", { user: u.username }) : u.username);
      cell(tr, u.role);
      var td = document.createElement("td");
      td.appendChild(button(t("access.js.reset", "Reset"), function () {
        return adminAccountCommand(":reset", "node.user.reset", u.username).then(function (r) {
          var once = r && r.once;
          var pw = (once && once.password) || (r && (r.password || r.one_time_password));
          // A hand-over reset answers with a one-time link instead of a password.
          var link = once && once.link;
          $("reset-result").textContent = pw ? t("access.js.oneTimePassword", "One-time password for {user}: {password}", { user: u.username, password: pw })
            : t("access.js.passwordReset", "Password reset for {user}.", { user: u.username }) + (link ? " " + link : "");
        });
      }));
      td.appendChild(button(u.role === "admin" ? t("access.js.demote", "Demote") : t("access.js.promote", "Promote"), function () {
        var isAdmin = u.role === "admin";
        return adminAccountCommand(isAdmin ? ":demote" : ":promote", isAdmin ? "node.user.demote" : "node.user.promote", u.username);
      }));
      td.appendChild(button(t("access.js.remove", "Remove"), function () {
        if (!window.confirm(t("access.js.confirmRemove", "Remove {user}?", { user: u.username }))) return null;
        return adminAccountCommand(":remove", "node.user.remove", u.username);
      }, "danger-button"));
      tr.appendChild(td);
      return tr;
    }));
  }

  function optional(path, show) {
    return api("GET", path).then(show, function (e) {
      if (e.status !== 404 && e.status !== 501 && e.status !== 503) throw e;
      show(null);
    });
  }

  function refresh() {
    return api("GET", V1 + "/account").then(function (profile) {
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
      if (e.status === 401) {
        localStorage.removeItem(TOKEN);
        $("signed-in").hidden = true;
        $("signin").hidden = false;
        say(t("access.js.signInPrompt", "Sign in with your Ragon account."));
      } else {
        say(e.message, true);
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
    fetch(V1 + "/account/token", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        grant_type: "password",
        username: $("username").value,
        password: $("password").value
      })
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
    api("DELETE", V1 + "/account/sessions", undefined, {
      "Admin-Confirm-Target": (me && me.username) || "sessions"
    }).then(refresh, function (e) { say(e.message, true); });
  });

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
      var code = (r && r.once && r.once.code) || (r && (r.code || r.pairing_code));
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
    api("DELETE", V1 + "/account", undefined, {
      "Admin-Confirm-Target": me.username
    }).then(function () {
      localStorage.removeItem(TOKEN);
      localStorage.removeItem(REFRESH);
      location.reload();
    }, function (e) { say(e.message, true); });
  });

  refresh();
})();
