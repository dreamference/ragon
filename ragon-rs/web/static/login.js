// The sign-in page of ragon web (AUTH §5.8, §14.4): the password grant through this server, the
// JWT kept in local storage until logout, the device code and Forgejo's authorization step.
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
  // A refusal in the page's language. A code the page knows reads as that text alone; any other keeps the
  // server's own code or words after it, so an unexpected failure can still be diagnosed.
  function refusal(body, known, text) {
    // Two shapes arrive: the OAuth one ({error: code, error_description}) and the API one
    // ({error: {code, message}}) that the accounts service answers device approvals with.
    var error = body ? body.error : undefined;
    var nested = error && typeof error === "object";
    var code = nested ? (typeof error.code === "string" ? error.code : "") : (typeof error === "string" ? error : "");
    if (code && known.indexOf(code) >= 0) return text;
    var words = nested ? error.message : body && body.error_description;
    var detail = (typeof words === "string" && words) || code;
    return detail ? text + " (" + detail + ")" : text;
  }
  var KEY = "ragon.session";
  var path = location.pathname;
  var query = new URLSearchParams(location.search);
  var $ = function (id) { return document.getElementById(id); };

  function saved() {
    try { return JSON.parse(localStorage.getItem(KEY) || "null"); } catch (e) { return null; }
  }
  function say(text, bad) {
    var box = $("message");
    box.textContent = text;
    box.className = bad ? "bad" : "ok";
  }
  function post(url, body, token, method) {
    var headers = { "Content-Type": "application/json" };
    if (token) headers.Authorization = "Bearer " + token;
    return fetch(url, { method: method || "POST", headers: headers, body: body ? JSON.stringify(body) : undefined })
      .then(function (r) { return r.json().catch(function () { return {}; }).then(function (j) { return { ok: r.ok, body: j }; }); });
  }
  function store(set) {
    var session = { access_token: set.access_token, refresh_token: set.refresh_token, at: Date.now() };
    localStorage.setItem(KEY, JSON.stringify(session));
    return post("/api/auth/session", { refresh_token: set.refresh_token }, set.access_token).then(function () { return session; });
  }
  function fresh() {
    var s = saved();
    if (!s || !s.refresh_token) return Promise.resolve(null);
    return post("/api/auth/refresh", { refresh_token: s.refresh_token }).then(function (r) {
      if (!r.ok) { localStorage.removeItem(KEY); return null; }
      return store(r.body);
    });
  }
  function show(id) {
    ["signin", "device", "authorize", "done"].forEach(function (name) { $(name).hidden = name !== id; });
  }
  function afterSignIn() {
    if (path === "/device") { show("device"); return; }
    if (path === "/oauth/authorize") { show("authorize"); return; }
    show("done");
  }
  function signIn(create) {
    post("/api/auth/login", { username: $("username").value, password: $("password").value, create: !!create }).then(function (r) {
      // The node's own sentence when the first account must be made on the node itself: it names the node
      // and the command to run there, which no table can say for it.
      if (!r.ok && r.body.error === "first_account_on_node" && r.body.error_description) { say(r.body.error_description, true); return; }
      if (!r.ok) { say(refusal(r.body, ["invalid_grant"], t("access.js.signInFailed", "Sign in failed.")), true); return; }
      store(r.body).then(function () { say("", false); afterSignIn(); });
    });
  }

  $("do-signin").addEventListener("click", function () { signIn(false); });
  $("do-create").addEventListener("click", function () { signIn(true); });
  $("do-logout").addEventListener("click", function () {
    var s = saved();
    localStorage.removeItem(KEY);
    if (s) post("/api/auth/session", null, s.access_token, "DELETE");
    say(t("access.js.signedOut", "Signed out."), false);
    show("signin");
  });
  $("do-approve").addEventListener("click", function () {
    var s = saved();
    if (!s) { show("signin"); return; }
    post("/api/auth/device", { user_code: $("user-code").value.replace(/[\s-]/g, "").toUpperCase() }, s.access_token).then(function (r) {
      say(r.ok ? t("access.js.approved", "Approved. You can go back to the other device.")
        : refusal(r.body, ["invalid_request", "invalid_grant", "expired_token", "access_denied"], t("access.js.codeRejected", "That code was not accepted.")), !r.ok);
    });
  });
  $("do-allow").addEventListener("click", function () {
    var s = saved();
    if (!s) { show("signin"); return; }
    var body = {};
    query.forEach(function (value, name) { body[name] = value; });
    post("/api/auth/authorize", body, s.access_token).then(function (r) {
      if (r.ok && r.body.redirect_to) { location.href = r.body.redirect_to; return; }
      say(refusal(r.body, ["access_denied"], t("access.js.notAllowed", "That was not allowed.")), true);
    });
  });
  if (query.get("user_code")) $("user-code").value = query.get("user_code");

  fresh().then(function (s) { if (s) afterSignIn(); else show("signin"); });
})();
