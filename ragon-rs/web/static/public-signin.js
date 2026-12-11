// The internet sign-in page (PUBLIC_WEB PW-28, PW-34). It posts the name and password to
// /auth/login, shows one sentence for every failure, and keeps nothing in the browser: the
// session is the node's host-only cookie, and the page never reads it.
(function () {
  "use strict";
  var $ = function (id) { return document.getElementById(id); };
  var csrf = "";
  function say(text, bad) {
    var box = $("message");
    box.textContent = text;
    box.className = bad ? "bad" : "ok";
  }
  function json(r) { return r.json().catch(function () { return {}; }); }

  $("signin").addEventListener("submit", function (event) {
    event.preventDefault();
    var button = $("do-signin");
    button.disabled = true;
    say("");
    fetch("/auth/login", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ username: $("username").value, password: $("password").value })
    }).then(function (r) {
      if (r.status === 429) { say("Too many attempts. Try again in a few minutes.", true); return null; }
      if (!r.ok) {
        return json(r).then(function (j) { say(j.error_description || "Sign-in failed.", true); return null; });
      }
      return json(r);
    }).then(function (j) {
      $("password").value = "";
      if (!j) return;
      csrf = j.csrf || "";
      if (j.must_change) {
        $("signin").hidden = true;
        $("change").hidden = false;
        say("This account must choose a new password before anything else.");
        return;
      }
      if (j.notice) { say(j.notice); $("again").hidden = true; setTimeout(go, 4000); return; }
      go();
    }).catch(function () { say("Sign-in failed.", true); }).then(function () { button.disabled = false; });
  });

  function go() { location.assign("/"); }

  $("change").addEventListener("submit", function (event) {
    event.preventDefault();
    fetch("/auth/password", {
      method: "POST",
      credentials: "same-origin",
      headers: { "Content-Type": "application/json", "x-ragon-csrf": csrf },
      body: JSON.stringify({ old: $("old").value, "new": $("new").value })
    }).then(function (r) {
      $("old").value = "";
      $("new").value = "";
      if (r.ok) {
        $("change").hidden = true;
        $("again").hidden = false;
        say("Password changed. Every internet session ended; sign in again.");
      } else {
        say("The password was not changed. Check the current password and use at least 12 characters.", true);
      }
    }).catch(function () { say("The password was not changed.", true); });
  });
})();
