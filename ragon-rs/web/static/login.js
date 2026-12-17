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

  // English, Portuguese, Spanish, German and French, as the launcher's own text (auth/strings.rs).
  var COMPANY = {
    en: { company: "Sign in with company account", first: "Your company account is new here. Choose a name for your account on this node.",
      name: "Name", next: "Continue", deny: "Deny", denied: "Denied. The other device was refused.", taken: "That name is taken. Choose another.",
      badname: "That name cannot be used. Choose another.", expired: "The company sign-in took too long. Start again.", refused: "Company sign-in did not work.",
      wait: "Too many attempts. Try again in a moment.", provider: "Company account: " },
    pt: { company: "Entrar com a conta da empresa", first: "A sua conta da empresa é nova aqui. Escolha um nome para a sua conta neste nó.",
      name: "Nome", next: "Continuar", deny: "Recusar", denied: "Recusado. O outro dispositivo foi recusado.", taken: "Esse nome já existe. Escolha outro.",
      badname: "Esse nome não pode ser usado. Escolha outro.", expired: "A entrada pela empresa demorou demais. Comece de novo.", refused: "A entrada pela empresa não funcionou.",
      wait: "Tentativas demais. Tente de novo daqui a pouco.", provider: "Conta da empresa: " },
    es: { company: "Iniciar sesión con la cuenta de la empresa", first: "Su cuenta de la empresa es nueva aquí. Elija un nombre para su cuenta en este nodo.",
      name: "Nombre", next: "Continuar", deny: "Rechazar", denied: "Rechazado. Se rechazó el otro dispositivo.", taken: "Ese nombre ya existe. Elija otro.",
      badname: "Ese nombre no se puede usar. Elija otro.", expired: "El inicio de sesión de la empresa tardó demasiado. Empiece de nuevo.", refused: "El inicio de sesión de la empresa no funcionó.",
      wait: "Demasiados intentos. Inténtelo de nuevo en un momento.", provider: "Cuenta de la empresa: " },
    de: { company: "Mit dem Firmenkonto anmelden", first: "Ihr Firmenkonto ist hier neu. Wählen Sie einen Namen für Ihr Konto auf diesem Knoten.",
      name: "Name", next: "Weiter", deny: "Ablehnen", denied: "Abgelehnt. Das andere Gerät wurde abgewiesen.", taken: "Dieser Name ist vergeben. Wählen Sie einen anderen.",
      badname: "Dieser Name ist nicht zulässig. Wählen Sie einen anderen.", expired: "Die Firmenanmeldung hat zu lange gedauert. Bitte neu beginnen.", refused: "Die Firmenanmeldung hat nicht funktioniert.",
      wait: "Zu viele Versuche. Bitte gleich noch einmal versuchen.", provider: "Firmenkonto: " },
    fr: { company: "Se connecter avec le compte d'entreprise", first: "Votre compte d'entreprise est nouveau ici. Choisissez un nom pour votre compte sur ce nœud.",
      name: "Nom", next: "Continuer", deny: "Refuser", denied: "Refusé. L'autre appareil a été refusé.", taken: "Ce nom est déjà pris. Choisissez-en un autre.",
      badname: "Ce nom ne peut pas être utilisé. Choisissez-en un autre.", expired: "La connexion d'entreprise a pris trop de temps. Recommencez.", refused: "La connexion d'entreprise n'a pas fonctionné.",
      wait: "Trop de tentatives. Réessayez dans un instant.", provider: "Compte d'entreprise : " }
  };
  var LANG = (function () {
    var wanted = (navigator.languages && navigator.languages.length ? navigator.languages : [navigator.language || "en"]);
    for (var i = 0; i < wanted.length; i++) {
      var code = String(wanted[i]).slice(0, 2).toLowerCase();
      if (COMPANY[code]) return code;
    }
    return "en";
  })();
  var t = function (key) { return COMPANY[LANG][key]; };
  document.documentElement.lang = LANG;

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
    ["signin", "first", "device", "authorize", "done"].forEach(function (name) {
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
      if (r.ok) remember("");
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

  // The company round trip leaves the page, so the code being approved waits in this tab only.
  var CODE_KEY = "ragon.user_code";
  function remember(code) {
    try { if (code) sessionStorage.setItem(CODE_KEY, code); else sessionStorage.removeItem(CODE_KEY); } catch (e) { /* no storage */ }
  }
  function remembered() {
    try { return sessionStorage.getItem(CODE_KEY) || ""; } catch (e) { return ""; }
  }
  if (query.get("user_code") && $("user-code")) $("user-code").value = query.get("user_code");
  else if (path === "/device" && remembered() && $("user-code")) $("user-code").value = remembered();

  function codeValue() { return $("user-code").value.replace(/[\s-]/g, "").toUpperCase(); }
  if ($("do-deny")) $("do-deny").addEventListener("click", function () {
    var s = saved();
    if (!s) { show("signin"); return; }
    request(BASE + "/device-approvals", { user_code: codeValue(), decision: "deny" }, s.access_token, "POST").then(function (r) {
      if (r.ok) remember("");
      say(r.ok ? t("denied") : (r.body.error_description || (r.body.error && r.body.error.message) || t("refused")), !r.ok);
    });
  });

  // Company sign-in: the button shows only when the node says it is on.
  // A page without the company sign-in elements keeps the plain sign-in.
  var hasCompany = Boolean($("do-company"));
  if (hasCompany) {
    $("do-company").textContent = t("company");
    $("do-deny").textContent = t("deny");
    $("do-first").textContent = t("next");
    $("first-intro").textContent = t("first");
    if ($("first-name").previousSibling) $("first-name").previousSibling.textContent = t("name") + " ";
  }
  function startCompany() {
    remember(path === "/device" ? codeValue() : "");
    request("/auth/enterprise/start", { purpose: "signin", return_to: path === "/device" ? "/device?company=1" : "/signin?company=1" }, null, "POST").then(function (r) {
      if (r.ok && r.body.authorization_url) { location.href = r.body.authorization_url; return; }
      say(r.body.error === "rate-limited" ? t("wait") : t("refused"), true);
    });
  }
  if (hasCompany) {
    $("do-company").addEventListener("click", startCompany);
    request("/auth/enterprise/mode", null, null, "GET").then(function (r) { $("company-box").hidden = !(r.ok && r.body.enabled === true); });
  }

  // A company identity new to this node: its one step is the choice of a name (400/409 keep the page).
  function firstStep(name) {
    return request("/auth/enterprise/first", name ? { username: name } : {}, null, "POST");
  }
  var firstReturn = "";
  function finishFirst() {
    firstStep($("first-name").value.trim()).then(function (r) {
      if (r.ok && r.body.access_token) {
        store(r.body).then(function (res) {
          if (!res.ok) { say(res.body.error_description || TEXT.wrongAccount, true); show("signin"); return; }
          say("", false);
          // A person who began on /device goes back there; only the two known pages are followed.
          if (firstReturn === "/device" || firstReturn === "/device?company=1") { location.href = "/device"; return; }
          afterSignIn();
        });
        return;
      }
      var err = r.body && r.body.error;
      if (err === "name-taken") say(t("taken"), true);
      else if (err === "bad-name") say(t("badname"), true);
      else if (err === "rate-limited") say(t("wait"), true);
      else { say(t(err === "expired" ? "expired" : "refused"), true); show("signin"); }
    });
  }
  if (hasCompany) {
    $("do-first").addEventListener("click", finishFirst);
    $("first-name").addEventListener("keydown", function (e) { if (e.key === "Enter") finishFirst(); });
  }
  function askFirst() {
    history.replaceState(null, "", path);
    return firstStep("").then(function (r) {
      if (!r.ok) { say(t(r.body && r.body.error === "expired" ? "expired" : "refused"), true); return null; }
      firstReturn = r.body.return_to || "";
      $("first-name").value = r.body.suggested || "";
      if (r.body.label) $("first-intro").textContent = t("provider") + r.body.label + ". " + t("first");
      show("first");
      $("first-name").focus();
      return "pending";
    });
  }

  // Back from the company provider: fetch the session that waits for this browser, once.
  function company() {
    if (query.get("company") === "new") return askFirst();
    if (query.get("company") !== "1") return fresh();
    history.replaceState(null, "", path);
    return request("/auth/enterprise/session", null, null, "POST").then(function (r) {
      // A failed handoff never falls back to a session an earlier person left in this browser.
      if (r.ok) return store(r.body).then(function (res) {
        if (!res.ok) say(res.body.error_description || TEXT.wrongAccount, true);
        return res.session;
      });
      say(t(r.body && r.body.error === "expired" ? "expired" : "refused"), true);
      return null;
    });
  }

  loadAuthorizeContext();

  company().then(function (s) {
    if (s === "pending") return;
    if (s) afterSignIn(); else show("signin");
  });
})();
