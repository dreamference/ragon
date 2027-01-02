// The sign-in page of ragon web (AUTH §5.8, §14.4) on the official Admin REST API (/api/admin/v1):
// the password grant through this server, the JWT kept in local storage until logout, the device
// code and Forgejo's authorization step.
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
  function refusal(body, text) {
    var why = refused(body);
    if (why.code || why.words) console.warn("refused:", why.code, why.words);
    return (why.code === "accounts_unavailable" && relayText(body.error.reason)) || text;
  }
  var KEY = "ragon.session";
  var BASE = "/api/admin/v1/access";
  var UI = {
    headingSignin: t("access.js.headingSignin", "Sign in"),
    headingSignedIn: t("access.js.headingSignedIn", "Signed in"),
    headingDevice: t("access.js.headingDevice", "Approve a device"),
    headingAuthorize: t("access.js.headingAuthorize", "Allow an application"),
    leadSignin: t("access.js.leadSignin", "Sign in with your account on this node, or create one."),
    leadDeviceSignin: t("access.js.leadDeviceSignin", "Sign in with your Ragon account to approve the device."),
    leadAuthorizeSignin: t("access.js.leadAuthorizeSignin", "Sign in with your Ragon account to review this application request."),
    authorizeGeneric: t("access.js.authorizeGeneric", "An application asks to sign in with your Ragon account. Continue only if you started this sign-in yourself."),
    allowGeneric: t("access.js.allowGeneric", "Allow application"),
    failed: t("access.js.failed", "That did not work."),
    wrongAccount: t("access.js.wrongAccount", "This ragon web belongs to another account."),
    signedOut: t("access.js.signedOut", "Signed out."),
    approved: t("access.js.approved", "Approved. You can go back to the other device."),
    codeRejected: t("access.js.codeRejected", "That code was not accepted."),
    notAllowed: t("access.js.notAllowed", "That was not allowed.")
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
  var TEXT = {
    en: { homeCode: "Open the company sign-in page on the main server and enter this code: ", homeOpen: "Open page", homeCancel: "Cancel", homeWait: "Waiting for approval on the main server.", check: "Request from {0}, {1}. Check it, then press Approve to allow it.", wrongAccount: "That company account is not the one this home serves.", codeExpired: "The code ran out. Start again.", unknownClient: "Unknown client", company: "Sign in with company account", first: "Your company account is new here. Choose a name for your account on this node.",
      name: "Name", next: "Continue", deny: "Deny", denied: "Denied. The other device was refused.", taken: "That name is taken. Choose another.",
      badname: "That name cannot be used. Choose another.", expired: "The company sign-in took too long. Start again.", refused: "Company sign-in did not work.",
      wait: "Too many attempts. Try again in a moment.", provider: "Company account: " },
    pt: { homeCode: "Abra a página de entrada da empresa no servidor principal e digite este código: ", homeOpen: "Abrir página", homeCancel: "Cancelar", homeWait: "Aguardando aprovação no servidor principal.", check: "Pedido de {0}, {1}. Confira e pressione Aprovar para permitir.", wrongAccount: "Essa conta da empresa não é a que esta casa atende.", codeExpired: "O código expirou. Comece de novo.", unknownClient: "Cliente desconhecido", company: "Entrar com a conta da empresa", first: "A sua conta da empresa é nova aqui. Escolha um nome para a sua conta neste nó.",
      name: "Nome", next: "Continuar", deny: "Recusar", denied: "Recusado. O outro dispositivo foi recusado.", taken: "Esse nome já existe. Escolha outro.",
      badname: "Esse nome não pode ser usado. Escolha outro.", expired: "A entrada pela empresa demorou demais. Comece de novo.", refused: "A entrada pela empresa não funcionou.",
      wait: "Tentativas demais. Tente de novo daqui a pouco.", provider: "Conta da empresa: " },
    es: { homeCode: "Abra la página de inicio de sesión de la empresa en el servidor principal e introduzca este código: ", homeOpen: "Abrir página", homeCancel: "Cancelar", homeWait: "Esperando la aprobación en el servidor principal.", check: "Solicitud de {0}, {1}. Compruébela y pulse Aprobar para permitirla.", wrongAccount: "Esa cuenta de empresa no es la que atiende este espacio.", codeExpired: "El código caducó. Empiece de nuevo.", unknownClient: "Cliente desconocido", company: "Iniciar sesión con la cuenta de la empresa", first: "Su cuenta de la empresa es nueva aquí. Elija un nombre para su cuenta en este nodo.",
      name: "Nombre", next: "Continuar", deny: "Rechazar", denied: "Rechazado. Se rechazó el otro dispositivo.", taken: "Ese nombre ya existe. Elija otro.",
      badname: "Ese nombre no se puede usar. Elija otro.", expired: "El inicio de sesión de la empresa tardó demasiado. Empiece de nuevo.", refused: "El inicio de sesión de la empresa no funcionó.",
      wait: "Demasiados intentos. Inténtelo de nuevo en un momento.", provider: "Cuenta de la empresa: " },
    de: { homeCode: "Öffnen Sie auf dem Hauptserver die Firmenanmeldung und geben Sie diesen Code ein: ", homeOpen: "Seite öffnen", homeCancel: "Abbrechen", homeWait: "Warte auf die Freigabe auf dem Hauptserver.", check: "Anfrage von {0}, {1}. Prüfen Sie sie und drücken Sie Genehmigen, um zuzulassen.", wrongAccount: "Dieses Firmenkonto gehört nicht zu diesem Bereich.", codeExpired: "Der Code ist abgelaufen. Bitte neu beginnen.", unknownClient: "Unbekannter Client", company: "Mit dem Firmenkonto anmelden", first: "Ihr Firmenkonto ist hier neu. Wählen Sie einen Namen für Ihr Konto auf diesem Knoten.",
      name: "Name", next: "Weiter", deny: "Ablehnen", denied: "Abgelehnt. Das andere Gerät wurde abgewiesen.", taken: "Dieser Name ist vergeben. Wählen Sie einen anderen.",
      badname: "Dieser Name ist nicht zulässig. Wählen Sie einen anderen.", expired: "Die Firmenanmeldung hat zu lange gedauert. Bitte neu beginnen.", refused: "Die Firmenanmeldung hat nicht funktioniert.",
      wait: "Zu viele Versuche. Bitte gleich noch einmal versuchen.", provider: "Firmenkonto: " },
    fr: { homeCode: "Ouvrez la page de connexion d\'entreprise sur le serveur principal et saisissez ce code : ", homeOpen: "Ouvrir la page", homeCancel: "Annuler", homeWait: "En attente de l\'approbation sur le serveur principal.", check: "Demande de {0}, {1}. Vérifiez-la puis appuyez sur Approuver pour l\'autoriser.", wrongAccount: "Ce compte d\'entreprise n\'est pas celui de cet espace.", codeExpired: "Le code a expiré. Recommencez.", unknownClient: "Client inconnu", company: "Se connecter avec le compte d'entreprise", first: "Votre compte d'entreprise est nouveau ici. Choisissez un nom pour votre compte sur ce nœud.",
      name: "Nom", next: "Continuer", deny: "Refuser", denied: "Refusé. L'autre appareil a été refusé.", taken: "Ce nom est déjà pris. Choisissez-en un autre.",
      badname: "Ce nom ne peut pas être utilisé. Choisissez-en un autre.", expired: "La connexion d'entreprise a pris trop de temps. Recommencez.", refused: "La connexion d'entreprise n'a pas fonctionné.",
      wait: "Trop de tentatives. Réessayez dans un instant.", provider: "Compte d'entreprise : " }
  };
  var LANG = (function () {
    // The server chose the page's language (cookie, then Accept-Language); the browser's list is the fallback.
    var served = document.documentElement.lang;
    var wanted = served ? [served] : (navigator.languages && navigator.languages.length ? navigator.languages : [navigator.language || "en"]);
    for (var i = 0; i < wanted.length; i++) {
      var code = String(wanted[i]).slice(0, 2).toLowerCase();
      if (TEXT[code]) return code;
    }
    return "en";
  })();
  var tc = function (key) { return TEXT[LANG][key]; };

  var tabs = window.ragonDeviceSession;
  // The stored text names one sign-in at one refresh: `store` never writes the same text twice.
  function stored() {
    try { return localStorage.getItem(KEY); } catch (e) { return null; }
  }
  function saved() {
    try { return JSON.parse(stored() || "null"); } catch (e) { return null; }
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
  function post(url, body, token, method) {
    var headers = {};
    if (body) headers["Content-Type"] = "application/json";
    if (token) headers.Authorization = "Bearer " + token;
    return fetch(url, { method: method || "POST", headers: headers, body: body ? JSON.stringify(body) : undefined })
      .then(function (r) { return r.json().catch(function () { return {}; }).then(function (j) { return { ok: r.ok, status: r.status, body: j, wait: r.headers && r.headers.get("Retry-After") }; }); });
  }
  // The next person on this tab must not send what the last one typed: empty both password fields
  // and hide the new-password one, on every sign-in, at Sign out and when the account name changes.
  function forgetPasswords() {
    if ($("password")) $("password").value = "";
    if ($("new-password")) $("new-password").value = "";
    if ($("new-password-row")) $("new-password-row").hidden = true;
  }
  // Something in the way of a change, such as a browser that gives no turn to write: nothing changed.
  function requestFailed(error) {
    if (error) console.warn("sign-in:", error.message || error);
    return t("access.js.requestFailedPlain", "Request failed.");
  }
  // Stores a new sign-in that was sent when the browser held `then` (`tabs.submitted`), or with `renewed`
  // (the stored text it was asked for) that session's next tokens.
  function store(set, browserGrant, renewed, then) {
    forgetPasswords();
    var ours, parts = browserGrant ? ["session", "account"] : ["session"];
    return tabs.exclusive(function () {
      if (renewed ? stored() !== renewed : !tabs.replaces(then, parts)) return false;
      if (renewed) tabs.renewed(set);
      // A browser grant is stored only once the node has taken it: until then the session there now stays.
      else if (!browserGrant) tabs.add(set);
      ours = stored();
      return true;
    }).then(function (written) {
      // Signed out, signed in anew or renewed by another tab meanwhile: this answer is for a session that is no more.
      if (!written && renewed) return { ok: true, session: saved(), body: {} };
      if (!written) return overtaken(set);
      if (!useAppSession) return { ok: true, session: set, body: {} };
      return handOver(set).then(function (r) {
        return tabs.exclusive(function () {
          // A renewal by another tab does not overtake a new sign-in: it renewed the one replaced here.
          if (browserGrant ? !tabs.replaces(then, parts) : stored() !== ours) return null;
          if (!r.ok) {
            if ((path === "/device" || path === "/oauth/authorize") && r.status === 403) {
              return { ok: true, session: set, body: {} };
            }
            // Only a refusal of the token ends the session; one that could not be checked is kept.
            if (!browserGrant && r.status === 401) tabs.end([tabs.held().session]);
            // Another account's home refused the session; the Account page's own sign-in is still good.
            if (!browserGrant && r.status === 403) localStorage.removeItem(KEY);
            return { ok: false, session: null, body: r.body || {} };
          }
          if (browserGrant) tabs.remember(set, browserGrant === "device");
          return { ok: true, session: set, body: r.body || {} };
        }).then(function (res) {
          if (res) return res;
          if (browserGrant) return overtaken(set, r.ok);
          if (r.ok) realign(set).catch(requestFailed);
          return instead(renewed);
        });
      });
    }).catch(function (error) {
      return { ok: false, session: null, body: { error_description: requestFailed(error) } };
    });
  }
  // What the page goes on with when its own answer was not stored: the sign-in the browser holds now.
  function instead(renewed) {
    var now = saved();
    return now || renewed ? { ok: true, session: now, body: {} } : { ok: false, session: null, body: { error_description: UI.signedOut } };
  }
  // A grant that another sign-in or a sign-out overtook ends, and no other sign-in with it. A node that
  // had taken it over (`attached`) gets back what this browser holds.
  function overtaken(set, attached) {
    return tabs.discard(set).then(function () {
      if (attached && saved()) return realign(saved());
    }).catch(requestFailed).then(function () { return instead(); });
  }
  function handOver(set) {
    return post(BASE + "/session", { refresh_token: set.refresh_token }, set.access_token);
  }
  // The node took `set` after another tab had signed out or in: it gets what this browser holds now.
  function realign(set) {
    var text = stored(), now = saved();
    if (!now) return post(BASE + "/session", null, set.access_token, "DELETE");
    return handOver(now).then(function (r) { if (r.ok && stored() !== text) return realign(now); });
  }
  function fresh() {
    var started;
    // A turn first: a browser that gives none could not keep the answer, and the token would be spent.
    return tabs.exclusive(function () { started = stored(); return saved(); }).then(function (s) {
      if (!s || !s.refresh_token) return null;
      return post(BASE + "/refresh", { refresh_token: s.refresh_token }).then(function (r) {
        if (!r.ok) {
          return tabs.exclusive(function () {
            // Signed out, or signed in anew, meanwhile: this answer is for a session that is no more.
            if (stored() !== started) return saved();
            // Only a refusal of the session ends it. The server keeps it through an outage: ask again later.
            if (r.status === 400 || r.status === 401) tabs.end([tabs.held().session]);
            return null;
          });
        }
        return store(r.body, undefined, started).then(function (res) {
          if (!res.ok) {
            say(refusal(res.body, why(res.body, UI.wrongAccount)), true);
            return null;
          }
          return res.session;
        });
      });
    }).catch(function (error) { say(requestFailed(error), true); return null; });
  }
  function updateSigninContext() {
    var lead = $("signin-lead");
    if (path === "/device") {
      setHeading(UI.headingDevice);
      if (lead) lead.textContent = UI.leadDeviceSignin;
    } else if (path === "/oauth/authorize") {
      setHeading(UI.headingAuthorize);
      if (lead) lead.textContent = UI.leadAuthorizeSignin;
    } else {
      setHeading(UI.headingSignin);
      if (lead) lead.textContent = UI.leadSignin;
    }
  }
  function show(id) {
    ["signin", "first", "device", "authorize", "done"].forEach(function (name) {
      var el = $(name);
      if (el) el.hidden = name !== id;
    });
    if (id === "signin") updateSigninContext();
    else if (id === "device") setHeading(UI.headingDevice);
    else if (id === "authorize") setHeading(UI.headingAuthorize);
    else if (id === "done") setHeading(UI.headingSignedIn);
  }
  var browserSignIn = document.documentElement.dataset && document.documentElement.dataset.browserSignin === "1";
  var reauth = path === "/signin" && query.get("reauth") === "1";
  function afterSignIn() {
    if (browserSignIn) { location.replace("/"); return; }
    if (path === "/device") { show("device"); return; }
    if (path === "/oauth/authorize") { show("authorize"); return; }
    show("done");
  }
  // The v1 routes say why in `error.message`; the older ones in `error_description`.
  function why(body, otherwise) {
    return body.error_description || (body.error && body.error.message) || otherwise;
  }
  function signedIn(res) {
    if (res.ok) return true;
    say(why(res.body, UI.wrongAccount), true);
    show("signin");
    return false;
  }
  // What a refused sign-in or Create tells the reader. Create's expected refusals say what to change: the
  // accounts service answers them as invalid_request with its (English) reason, a taken name ending in
  // "already exists."; the name in the text is the one typed here, never the service's words.
  function signInRefusal(body, create) {
    var why = refused(body);
    if (why.code === "wrong_account") return UI.wrongAccount;
    if (why.code === "password_change_required") return t("access.js.newPasswordNeeded", "Choose a new password to sign in.");
    if (!create || why.code === "invalid_grant") return t("access.js.signInFailed", "Sign in failed.");
    if (why.code !== "invalid_request") return t("access.js.createFailed", "The account could not be created.");
    if (/ already exists\.$/.test(why.words)) {
      return t("access.js.nameTaken", "{name} is already taken. Choose a different username.", { name: $("username").value });
    }
    return t("access.js.createInvalid", "Choose a username of 1 to 32 characters using letters A-Z and a-z, digits, '.', '_' or '-', and a password of at most 256 characters.");
  }
  // A sign-in limit answers like a wrong password, with `Retry-After`: the page says to wait, and how long.
  function waitText(header) {
    var seconds = /^\d+$/.test(header || "") ? Number(header) : 0;
    if (!seconds) return "";
    return seconds < 60 ? t("access.js.tooManySeconds", "Too many attempts. Wait {n} s and try again.", { n: seconds })
      : t("access.js.tooManyMinutes", "Too many attempts. Wait {n} min and try again.", { n: Math.ceil(seconds / 60) });
  }
  function hasBrowserAccount() {
    return useAppSession && path === "/signin" && Boolean(localStorage.getItem("ragon.account.token"));
  }
  // What the browser held when the person began the company sign-in, which leaves the page and comes back.
  var BEGUN_KEY = "ragon.signin.begun", begun = tabs.submitted();
  try { begun = JSON.parse(sessionStorage.getItem(BEGUN_KEY)) || begun; } catch (e) { /* no storage */ }
  function begin() {
    begun = tabs.submitted();
    try { sessionStorage.setItem(BEGUN_KEY, JSON.stringify(begun)); } catch (e) { /* no storage */ }
  }
  // Whether a finished company sign-in also asks for the cookie that opens the web page, as a password does
  // (`signIn`): on the locked page, and in a browser that holds a web account already.
  function companyDevice() {
    return browserSignIn || hasBrowserAccount() ? { remember_device: true } : null;
  }
  // `device`: what the grant was asked with (`companyDevice`); the node set the cookie then, or refused.
  function storeCompany(set, device) {
    try { sessionStorage.removeItem(BEGUN_KEY); } catch (e) { /* no storage */ }
    return store(set, device ? "device" : hasBrowserAccount() ? "company" : undefined, undefined, begun);
  }
  function signIn(create) {
    var request = { username: $("username").value, password: $("password").value, create: !!create };
    var remoteEmpty = t("access.js.emptyPasswordLocalOnly", "An empty password works only on the node itself. Choose a new one there, or ask an administrator for a one-time password.");
    if (!request.password && document.documentElement.dataset.remotePassword === "1") {
      forgetPasswords();
      say(remoteEmpty, true);
      return;
    }
    if (browserSignIn) request.served_page = true;
    // A password sign-in on an existing browser uses the same device grant as the locked page.
    var rememberBrowser = browserSignIn || (!create && hasBrowserAccount());
    if (rememberBrowser) request.remember_device = true;
    if (!$("new-password-row").hidden) request.new_password = $("new-password").value;
    var then = tabs.submitted();
    post(BASE + "/logins", request).then(function (r) {
      var code = r.body && r.body.error && (r.body.error.code || r.body.error);
      if (!r.ok && code === "empty_password_local_only") {
        forgetPasswords();
        say(remoteEmpty, true);
        return;
      }
      if (!r.ok && code === "password_change_required") {
        $("new-password-row").hidden = false;
        say(t("access.js.newPasswordNeeded", "Choose a new password to sign in."), true);
        return;
      }
      // The node's own sentence when the first account must be made on the node itself: it names the node
      // and the command to run there, which no table can say for it.
      // A refusal may come with no JSON or with a JSON null: it then reads as the page's generic text.
      var own = r.body && (r.body.error_description || (r.body.error && r.body.error.message));
      if (!r.ok && code === "first_account_on_node" && r.body.error_description) { say(r.body.error_description, true); return; }
      if (!r.ok && code === "first_account_on_node" && own) { say(own, true); return; }
      var wait = code === "invalid_grant" || code === "rate_limited" ? waitText(r.wait) : "";
      if (!r.ok) { say(refusal(r.body, wait || signInRefusal(r.body, create)), true); return; }
      store(r.body, rememberBrowser ? "device" : undefined, undefined, then).then(function (res) { if (signedIn(res)) { say("", false); afterSignIn(); } });
    });
  }

  // Ends the sign-in this browser holds at the click, whatever another tab stores before the answers. The
  // page says so once the node has ended it; until then all that a next try needs stays stored.
  function signOut() {
    var s = saved(), was = tabs.held().session;
    (s ? tabs.signOut(was, function () { return tabs.leave(s); }) : Promise.resolve()).then(function () {
      if (s && s.device) { location.replace("/"); return; }
      forgetPasswords();
      say(UI.signedOut, false);
      show("signin");
    }).catch(function (error) { say(requestFailed(error), true); });
  }
  if ($("signin-form")) {
    $("password").required = false;
    $("signin-form").addEventListener("submit", function (ev) { ev.preventDefault(); signIn(false); });
  }
  if ($("username")) $("username").addEventListener("input", forgetPasswords);
  if ($("do-create")) $("do-create").addEventListener("click", function () { signIn(true); });
  ["do-logout", "do-device-logout", "do-authorize-logout"].forEach(function (id) {
    if ($(id)) $(id).addEventListener("click", signOut);
  });
  // Approve checks the request first: who asks, from where and since when. A second press allows it.
  var checked = "";
  if ($("user-code")) $("user-code").addEventListener("input", function () { checked = ""; $("request-info").textContent = ""; });
  function approveDevice() {
    var s = saved();
    if (!s) { show("signin"); return; }
    var code = codeValue();
    if (checked !== code) {
      post(BASE + "/device-approvals", { user_code: code, decision: "check" }, s.access_token).then(function (r) {
        if (!r.ok) { say(refusal(r.body, t("access.js.codeRejected", "That code was not accepted.")), true); return; }
        var ago = new Date(r.body.requested_at * 1000).toLocaleTimeString();
        var who = r.body.client || tc("unknownClient");
        if (r.body.machine) who += ", " + r.body.machine;
        $("request-info").textContent = tc("check").replace("{0}", who).replace("{1}", ago);
        checked = code;
        say("", false);
      });
      return;
    }
    post(BASE + "/device-approvals", { user_code: code }, s.access_token).then(function (r) {
      if (r.ok) remember("");
      say(r.ok ? t("access.js.approved", "Approved. You can go back to the other device.") : refusal(r.body, t("access.js.codeRejected", "That code was not accepted.")), !r.ok);
    });
  }
  if ($("device-form")) {
    $("device-form").addEventListener("submit", function (ev) { ev.preventDefault(); approveDevice(); });
  }
  function loadAuthorizeContext() {
    if (path !== "/oauth/authorize") return;
    var detail = $("authorize-detail");
    var allowBtn = $("do-allow");
    if (detail) detail.textContent = UI.authorizeGeneric;
    if (allowBtn) allowBtn.textContent = UI.allowGeneric;
    var ds = document.documentElement && document.documentElement.dataset ? document.documentElement.dataset : {};
    if (typeof ds.authorizeApp === "string" && ds.authorizeApp) {
      var hasHost = typeof ds.authorizeHost === "string" && ds.authorizeHost;
      if (detail) {
        detail.textContent = hasHost
          ? t("access.js.authorizeAppHost", "{app} on {host} asks to sign in with your Ragon account.", { app: ds.authorizeApp, host: ds.authorizeHost })
          : t("access.js.authorizeApp", "{app} asks to sign in with your Ragon account.", { app: ds.authorizeApp });
      }
      if (allowBtn) allowBtn.textContent = t("access.js.allowNamed", "Allow {app}", { app: ds.authorizeApp });
    }
  }

  if ($("do-allow")) $("do-allow").addEventListener("click", function () {
    var s = saved();
    if (!s) { show("signin"); return; }
    var body = {};
    query.forEach(function (value, name) { body[name] = value; });
    post(BASE + "/authorizations", body, s.access_token).then(function (r) {
      var target = r.body && (r.body.redirect || r.body.redirect_to);
      if (r.ok && target) { location.href = target; return; }
      say(refusal(r.body, t("access.js.notAllowed", "That was not allowed.")), true);
    });
  });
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
    post(BASE + "/device-approvals", { user_code: codeValue(), decision: "deny" }, s.access_token).then(function (r) {
      if (r.ok) remember("");
      say(r.ok ? tc("denied") : refusal(r.body, tc("refused")), !r.ok);
    });
  });

  // Company sign-in: the button shows only when the node says it is on.
  // A page without the company sign-in elements keeps the plain sign-in.
  var hasCompany = Boolean($("do-company"));
  if (hasCompany) {
    $("do-company").textContent = tc("company");
  }
  // The locked page has the button but neither the device approval nor the choice of a first name.
  var hasFirst = Boolean($("do-first"));
  if (hasFirst) {
    $("do-deny").textContent = tc("deny");
    $("do-first").textContent = tc("next");
    $("first-intro").textContent = tc("first");
    if ($("first-name").previousSibling) $("first-name").previousSibling.textContent = tc("name") + " ";
  }
  // A home at another origin cannot take the provider's redirect: it shows a code to approve at the
  // main server and fetches its session once, with a cookie only this browser holds.
  var isHome = false, homeTimer = null;
  function stopHome() {
    if (homeTimer) clearTimeout(homeTimer);
    homeTimer = null;
    $("home-box").hidden = true;
  }
  function pollHome(deadline, wait) {
    homeTimer = setTimeout(function () {
      var device = companyDevice();
      post("/auth/enterprise/home/session", device).then(function (r) {
        if (r.ok && r.body.access_token) { stopHome(); storeCompany(r.body, device).then(function (res) { if (signedIn(res)) { say("", false); afterSignIn(); } }); return; }
        var err = r.body && r.body.error;
        if (err === "authorization_pending" || err === "slow_down") {
          if (Date.now() < deadline) pollHome(deadline, 5000); else { stopHome(); say(tc("codeExpired"), true); }
          return;
        }
        stopHome();
        say(err === "wrong-account" ? tc("wrongAccount") : err === "access_denied" ? tc("denied") : err === "expired_token" ? tc("codeExpired") : tc("refused"), true);
      });
    }, wait);
  }
  function startHome() {
    post("/auth/enterprise/home/start").then(function (r) {
      if (!r.ok) { say(r.body.error === "rate-limited" ? tc("wait") : tc("refused"), true); return; }
      $("home-code").textContent = tc("homeCode") + r.body.user_code;
      // Only a web address is followed; anything else leaves the link unset.
      if (/^https?:\/\//i.test(r.body.verification_uri || "")) $("home-open").href = r.body.verification_uri + "?user_code=" + encodeURIComponent(r.body.user_code);
      $("home-box").hidden = false;
      $("home-cancel").focus();
      say("", false);
      pollHome(Date.now() + (r.body.expires_in || 300) * 1000, 5000);
    });
  }
  function startCompany() {
    begin();
    if (isHome) { startHome(); return; }
    remember(path === "/device" ? codeValue() : "");
    post("/auth/enterprise/start", { purpose: "signin", return_to: path === "/device" ? "/device?company=1" : browserSignIn ? "/?company=1" : "/signin?company=1" }).then(function (r) {
      if (r.ok && r.body.authorization_url) { location.href = r.body.authorization_url; return; }
      say(r.body.error === "rate-limited" ? tc("wait") : tc("refused"), true);
    });
  }
  if (hasCompany) {
    $("do-company").addEventListener("click", startCompany);
    $("home-open").textContent = tc("homeOpen");
    $("home-cancel").textContent = tc("homeCancel");
    $("home-wait").textContent = tc("homeWait");
    $("home-cancel").addEventListener("click", function () { stopHome(); $("do-company").focus(); });
    post("/auth/enterprise/mode", null, null, "GET").then(function (r) {
      $("company-box").hidden = !(r.ok && r.body.enabled === true);
      isHome = r.ok && r.body.home === true;
    });
  }

  // A company identity new to this node: its one step is the choice of a name (400/409 keep the page).
  function firstStep(name) {
    return post("/auth/enterprise/first", name ? { username: name } : {});
  }
  var firstReturn = "";
  function finishFirst() {
    firstStep($("first-name").value.trim()).then(function (r) {
      if (r.ok && r.body.access_token) {
        storeCompany(r.body).then(function (res) {
          if (!signedIn(res)) return;
          say("", false);
          // A person who began on /device goes back there; only the two known pages are followed.
          if (firstReturn === "/device" || firstReturn === "/device?company=1") { location.href = "/device"; return; }
          afterSignIn();
        });
        return;
      }
      var err = r.body && r.body.error;
      if (err === "name-taken") say(tc("taken"), true);
      else if (err === "bad-name") say(tc("badname"), true);
      else if (err === "rate-limited") say(tc("wait"), true);
      else { say(tc(err === "expired" ? "expired" : "refused"), true); show("signin"); }
    });
  }
  if (hasFirst) {
    $("do-first").addEventListener("click", finishFirst);
    $("first-name").addEventListener("keydown", function (e) { if (e.key === "Enter") finishFirst(); });
  }
  function askFirst() {
    history.replaceState(null, "", path);
    return firstStep("").then(function (r) {
      if (!r.ok) { say(tc(r.body && r.body.error === "expired" ? "expired" : "refused"), true); return null; }
      firstReturn = r.body.return_to || "";
      $("first-name").value = r.body.suggested || "";
      if (r.body.label) $("first-intro").textContent = tc("provider") + r.body.label + ". " + tc("first");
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
    var device = companyDevice();
    return post("/auth/enterprise/session", device).then(function (r) {
      // A failed handoff never falls back to a session an earlier person left in this browser.
      if (r.ok) return storeCompany(r.body, device).then(function (res) { return signedIn(res) ? res.session : "pending"; });
      var why = r.body && r.body.error;
      say(tc(why === "expired" ? "expired" : why === "wrong-account" ? "wrongAccount" : "refused"), true);
      return null;
    });
  }

  loadAuthorizeContext();

  // The locked page goes on only with a company sign-in that began on it.
  if (reauth || (browserSignIn && query.get("company") !== "1")) { show("signin"); return; }
  company().then(function (s) {
    if (s === "pending") return;
    if (s) afterSignIn(); else show("signin");
  });
})();
