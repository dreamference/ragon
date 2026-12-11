// The Settings, Devices list of the account's internet sessions (PUBLIC_WEB PW-31): lists
// GET /auth/sessions, ends one with DELETE /auth/sessions/{handle}. Text only, never markup.
(function () {
  "use strict";
  var $ = function (id) { return document.getElementById(id); };
  var csrf = "";
  function say(text, bad) {
    var box = $("message");
    box.textContent = text;
    box.className = bad ? "bad" : "ok";
  }
  function when(seconds) { return new Date(seconds * 1000).toLocaleString(); }
  function toSignIn() { location.assign("/signin"); }
  function cell(row, text) {
    var td = document.createElement("td");
    td.textContent = text;
    row.appendChild(td);
    return td;
  }
  function end(handle, current) {
    fetch("/auth/sessions/" + encodeURIComponent(handle), {
      method: "DELETE", credentials: "same-origin", headers: { "x-ragon-csrf": csrf }
    }).then(function (r) {
      if (current && r.ok) { toSignIn(); return; }
      if (!r.ok) { say("The session could not be ended.", true); return; }
      load();
    }).catch(function () { say("The session could not be ended.", true); });
  }
  function render(list) {
    var rows = $("rows");
    while (rows.firstChild) rows.removeChild(rows.firstChild);
    list.forEach(function (s) {
      var tr = document.createElement("tr");
      cell(tr, when(s.created));
      cell(tr, when(s.last_seen));
      cell(tr, s.current ? "this one" : "");
      var button = document.createElement("button");
      button.type = "button";
      button.textContent = "End";
      button.addEventListener("click", function () { end(s.handle, s.current); });
      cell(tr, "").appendChild(button);
      rows.appendChild(tr);
    });
  }
  function load() {
    fetch("/auth/sessions", { credentials: "same-origin" }).then(function (r) {
      if (r.status === 401) { toSignIn(); return null; }
      return r.json();
    }).then(function (j) { if (j) { say(""); render(j.sessions || []); } })
      .catch(function () { say("The list could not be read.", true); });
  }
  // Sign out only on a confirmed answer: the session is still live after a refusal or a failure,
  // so say so and let the click be repeated. A click before the CSRF token is known fetches it first.
  function signOut() {
    var failed = function () { say("Sign out failed; you are still signed in. Try again.", true); };
    if (!csrf) { loadCsrf(function () { if (csrf) signOut(); else failed(); }); return; }
    fetch("/auth/logout", { method: "POST", credentials: "same-origin", headers: { "x-ragon-csrf": csrf } }).then(function (r) {
      if (r.ok || r.status === 401) { toSignIn(); return; }
      failed();
    }).catch(failed);
  }
  $("sign-out").addEventListener("click", signOut);
  function loadCsrf(done) {
    fetch("/auth/csrf", { credentials: "same-origin" }).then(function (r) {
      if (r.status === 401) { toSignIn(); return null; }
      return r.ok ? r.json() : null;
    }).then(function (j) { if (j) csrf = j.csrf || ""; done(); }).catch(done);
  }
  loadCsrf(function () { if (csrf) load(); else say("The list could not be read.", true); });
})();
