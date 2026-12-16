// The sign-in page of ragon web (AUTH §5.8, §14.4) on the official Admin REST API (/api/admin/v1):
// the password grant through this server, the JWT kept in local storage until logout, the device
// code and Forgejo's authorization step.
(function () {
  "use strict";
  var KEY = "ragon.session";
  var BASE = "/api/admin/v1/access";
  var TEXT = {
    headingSignin: "Sign in",
    headingSignedIn: "Signed in",
    headingDevice: "Approve a device",
    headingAuthorize: "Allow an application",
    leadSignin: "Sign in with your account on this node, or create one.",
    leadDeviceSignin: "Sign in with your Ragon account to approve the device.",
    leadAuthorizeSignin: "Sign in with your Ragon account to review this application request.",
    authorizeGeneric: "An application asks to sign in with your Ragon account. Continue only if you started this sign-in yourself.",
    allowGeneric: "Allow application",
    allowNamedPrefix: "Allow ",
    failed: "That did not work.",
    wrongAccount: "This ragon web belongs to another account.",
    signedOut: "Signed out.",
    approved: "Approved. You can go back to the other device.",
    codeRejected: "That code was not accepted.",
    notAllowed: "That was not allowed."
  };
  var path = location.pathname;
  var query = new URLSearchParams(location.search);
  var $ = function (id) { return document.getElementById(id); };
  var useAppSession = Boolean(
    document.documentElement &&
    document.documentElement.dataset &&
    document.documentElement.dataset.appSession === "1"
  );

  function saved() {
    try { return JSON.parse(localStorage.getItem(KEY) || "null"); } catch (e) { return null; }
  }
  function say(text, bad) {
    var box = $("message");
    if (!box) return;
    box.textContent = text;
    box.className = bad ? "bad" : "ok";
  }
  function setHeading(title) {
    var h1 = $("page-title") || (document.querySelector ? document.querySelector("h1") : null);
    if (h1) h1.textContent = title;
    document.title = title + " - Ragon";
  }
  function request(url, body, token, method) {
    var headers = {};
    if (body !== null && body !== undefined) headers["Content-Type"] = "application/json";
    if (token) headers.Authorization = "Bearer " + token;
    var init = { method: method || "POST", headers: headers };
    if (body !== null && body !== undefined) init.body = JSON.stringify(body);
    return fetch(url, init).then(function (r) {
      return r.json().catch(function () { return {}; }).then(function (j) { return { ok: r.ok, status: r.status, body: j }; });
    });
  }
  function store(set) {
    var session = { access_token: set.access_token, refresh_token: set.refresh_token, at: Date.now() };
    localStorage.setItem(KEY, JSON.stringify(session));
    if (!useAppSession) {
      return Promise.resolve({ ok: true, session: session, body: {} });
    }
    return request(BASE + "/session", { refresh_token: set.refresh_token }, set.access_token, "POST").then(function (r) {
      if (!r.ok) {
        if ((path === "/device" || path === "/oauth/authorize") && r.status === 403) {
          return { ok: true, session: session, body: {} };
        }
        if (r.status === 401 || r.status === 403) {
          localStorage.removeItem(KEY);
        }
        return { ok: false, session: null, body: r.body || {} };
      }
      return { ok: true, session: session, body: r.body || {} };
    });
  }
  function fresh() {
    var s = saved();
    if (!s || !s.refresh_token) return Promise.resolve(null);
    return request(BASE + "/refresh", { refresh_token: s.refresh_token }, null, "POST").then(function (r) {
      if (!r.ok) { localStorage.removeItem(KEY); return null; }
      return store(r.body).then(function (res) {
        if (!res.ok) {
          say(res.body.error_description || (res.body.error && res.body.error.message) || TEXT.wrongAccount, true);
          return null;
        }
        return res.session;
      });
    });
  }
  function updateSigninContext() {
    var lead = $("signin-lead");
    if (path === "/device") {
      setHeading(TEXT.headingDevice);
      if (lead) lead.textContent = TEXT.leadDeviceSignin;
    } else if (path === "/oauth/authorize") {
      setHeading(TEXT.headingAuthorize);
      if (lead) lead.textContent = TEXT.leadAuthorizeSignin;
    } else {
      setHeading(TEXT.headingSignin);
      if (lead) lead.textContent = TEXT.leadSignin;
    }
  }
  function show(id) {
    ["signin", "device", "authorize", "done"].forEach(function (name) {
      var el = $(name);
      if (el) el.hidden = name !== id;
    });
    if (id === "signin") updateSigninContext();
    else if (id === "device") setHeading(TEXT.headingDevice);
    else if (id === "authorize") setHeading(TEXT.headingAuthorize);
    else if (id === "done") setHeading(TEXT.headingSignedIn);
  }
  function afterSignIn() {
    if (path === "/device") { show("device"); return; }
    if (path === "/oauth/authorize") { show("authorize"); return; }
    show("done");
  }
  function signIn(create) {
    request(BASE + "/logins", { username: $("username").value, password: $("password").value, create: !!create }, null, "POST").then(function (r) {
      if (!r.ok) { say(r.body.error_description || (r.body.error && r.body.error.message) || TEXT.failed, true); return; }
      store(r.body).then(function (res) {
        if (!res.ok) {
          say(res.body.error_description || (res.body.error && res.body.error.message) || TEXT.wrongAccount, true);
          show("signin");
          return;
        }
        say("", false);
        afterSignIn();
      });
    });
  }
  function signOut() {
    var s = saved();
    localStorage.removeItem(KEY);
    if (s && s.access_token) request(BASE + "/session", null, s.access_token, "DELETE");
    say(TEXT.signedOut, false);
    show("signin");
  }
  function approveDevice() {
    var s = saved();
    if (!s) { show("signin"); return; }
    request(BASE + "/device-approvals", { user_code: $("user-code").value.replace(/[\s-]/g, "").toUpperCase() }, s.access_token, "POST").then(function (r) {
      say(r.ok ? TEXT.approved : (r.body.error_description || (r.body.error && r.body.error.message) || TEXT.codeRejected), !r.ok);
    });
  }
  function loadAuthorizeContext() {
    if (path !== "/oauth/authorize") return;
    var detail = $("authorize-detail");
    var allowBtn = $("do-allow");
    if (detail) detail.textContent = TEXT.authorizeGeneric;
    if (allowBtn) allowBtn.textContent = TEXT.allowGeneric;
    var ds = document.documentElement && document.documentElement.dataset ? document.documentElement.dataset : {};
    if (typeof ds.authorizeApp === "string" && ds.authorizeApp) {
      var hostText = typeof ds.authorizeHost === "string" && ds.authorizeHost ? " on " + ds.authorizeHost : "";
      if (detail) detail.textContent = ds.authorizeApp + hostText + " asks to sign in with your Ragon account.";
      if (allowBtn) allowBtn.textContent = TEXT.allowNamedPrefix + ds.authorizeApp;
    }
  }

  if ($("signin-form")) {
    $("signin-form").addEventListener("submit", function (ev) {
      ev.preventDefault();
      signIn(false);
    });
  } else if ($("do-signin")) {
    $("do-signin").addEventListener("click", function () { signIn(false); });
  }
  if ($("do-create")) $("do-create").addEventListener("click", function () { signIn(true); });

  ["do-logout", "do-device-logout", "do-authorize-logout"].forEach(function (id) {
    if ($(id)) $(id).addEventListener("click", signOut);
  });

  if ($("device-form")) {
    $("device-form").addEventListener("submit", function (ev) {
      ev.preventDefault();
      approveDevice();
    });
  } else if ($("do-approve")) {
    $("do-approve").addEventListener("click", approveDevice);
  }

  if ($("do-allow")) {
    $("do-allow").addEventListener("click", function () {
      var s = saved();
      if (!s) { show("signin"); return; }
      var body = {};
      query.forEach(function (value, name) { body[name] = value; });
      request(BASE + "/authorizations", body, s.access_token, "POST").then(function (r) {
        if (r.ok && r.body.redirect_to) { location.href = r.body.redirect_to; return; }
        say(r.body.error_description || (r.body.error && r.body.error.message) || TEXT.notAllowed, true);
      });
    });
  }

  if (query.get("user_code") && $("user-code")) $("user-code").value = query.get("user_code");
  loadAuthorizeContext();

  fresh().then(function (s) { if (s) afterSignIn(); else show("signin"); });
})();
