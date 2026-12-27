// The page behind an invite or reset link (admin UI spec T21). The one-time token comes in the address's
// fragment, which the browser sends to no server (in an old link, in its query); it is taken out of the address before anything is asked,
// kept in this script alone and sent in a request body.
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
  var $ = function (id) { return document.getElementById(id); };
  var secret = "";
  var busy = false;
  // The link the page is about: an answer to a request made for an earlier one changes nothing.
  var turn = 0;

  function say(text, bad) {
    $("message").textContent = text;
    $("message").className = bad ? "bad" : "";
  }

  function show(section) {
    ["ask", "set", "done"].forEach(function (id) { $(id).hidden = id !== section; });
  }

  // The refusal in the page's language; the service's own words go to the console only.
  function refusal(status, body) {
    var error = (body && body.error) || {};
    console.warn("refused:", status, error.code, error.message);
    if (status === 429) return t("access.js.inviteLimited", "Too many attempts. Wait a few minutes and try again.");
    switch (error.code) {
      case "invalid_invite": return t("access.js.inviteInvalid", "This link or code is not valid, was used or has expired. Ask for a new one.");
      case "bad_name": return t("access.js.inviteName", "A name has 1 to 32 letters, digits, dots, underscores or hyphens.");
      case "name_taken": return t("access.js.nameTaken", "{name} is already taken. Choose a different username.", { name: $("name").value.trim() });
      case "password_policy": return t("access.js.invitePassword", "That password cannot be used. Use 12 to 256 characters and no common password.");
      case "password_refused": return t("access.js.invitePasswordBasic", "That password cannot be used. Use 1 to 256 characters.");
      case "company": return t("access.js.inviteCompany", "Sign in with your company account instead.");
      default: return t("access.js.requestFailedPlain", "Request failed.");
    }
  }

  // One request at a time: a second press must not use the link up twice. `done` says whether it could
  // use the answer.
  function ask(step, body, done) {
    if (busy) return;
    busy = true;
    var asked = turn;
    fetch("/api/auth/invite/" + step, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) })
      .then(function (r) {
        return r.json().catch(function () { return null; }).then(function (answer) {
          if (asked !== turn) return;
          busy = false;
          if (r.ok && done(answer || {})) return;
          say(refusal(r.status, answer), true);
          // What opens nothing any more takes the form away; the code of another invite can be typed.
          if (answer && answer.error && answer.error.code === "invalid_invite") { secret = ""; show("ask"); }
        });
      })
      .catch(function () {
        if (asked !== turn) return;
        busy = false;
        say(t("access.js.unreachable", "Could not reach Ragon. Check your connection and try again."), true);
      });
  }

  function open(value) {
    ask("open", { secret: value }, function (answer) {
      if (answer.kind !== "invite" && answer.kind !== "reset") return false;
      var invite = answer.kind === "invite";
      secret = value;
      say("");
      ["name-row", "invite-lead"].forEach(function (id) { $(id).hidden = !invite; });
      $("reset-lead").hidden = invite;
      show("set");
      $(invite ? "name" : "password").focus();
      return true;
    });
  }

  // The link's token, taken out of the address and of the browser's history. Links made before 0.9.12
  // have it in the query. Whatever the page held for an earlier link goes.
  function start() {
    var found = /^#token=([A-Za-z0-9_-]+)$/.exec(location.hash) || /^\?token=([A-Za-z0-9_-]+)$/.exec(location.search);
    if (location.hash || location.search) history.replaceState(null, "", location.pathname);
    turn += 1;
    busy = false;
    secret = "";
    ["code", "name", "password", "repeat"].forEach(function (id) { $(id).value = ""; });
    say("");
    show(found ? "" : "ask");
    if (found) open(found[1]);
  }

  $("code-form").addEventListener("submit", function (event) {
    event.preventDefault();
    var code = $("code").value.trim();
    if (code) open(code);
  });

  $("set-form").addEventListener("submit", function (event) {
    event.preventDefault();
    var password = $("password").value;
    if (password !== $("repeat").value) {
      say(t("access.js.inviteMismatch", "The two passwords are not the same."), true);
      return;
    }
    ask("redeem", { secret: secret, username: $("name").value.trim(), password: password }, function (answer) {
      if (typeof answer.username !== "string") return false;
      var name = { name: answer.username };
      secret = $("password").value = $("repeat").value = "";
      say(answer.sign_in
        ? t("access.js.inviteDone", "Your password is set. Sign in as {name}.", name)
        : t("access.js.inviteElsewhere", "Your password is set. Sign in as {name} in the Ragon app or with ragon login on your own device.", name));
      $("sign-in-row").hidden = !answer.sign_in;
      show("done");
      return true;
    });
  });

  // A second link pasted into this tab changes the fragment only and loads nothing.
  window.addEventListener("hashchange", function () { if (location.hash) start(); });
  start();
})();
