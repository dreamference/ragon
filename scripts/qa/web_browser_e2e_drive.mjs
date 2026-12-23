#!/usr/bin/env node
// The page half of the browser end-to-end run (ragon-rs/web/tests/browser_e2e.rs): a real
// Chromium opens the shipped pages of a real `ragon web` server that talks to a real accounts
// service, submits their forms and checks what the accounts service and the server then hold.
// The Forge scenario exercises the shipped proxy and browser guard against a scripted upstream.
// Other judgments read the accounts service or ask the Rust test for the server's own state.
//
//   stdin  first line: {url, accounts, modules, codes: [one-time login codes], ann, cat, dan}
//          then one line per answer to a probe.
//   stdout one JSON line per observation: {check, ok, detail?} or {probe: name} (the Rust test
//          answers {"value": ...} on stdin).
//   argv   --scenarios a,b,c   (default: all)   --modules DIR: where `playwright` is installed.
import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import { resolve } from "node:path";

const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const next = async () => JSON.parse((await lines.next()).value);
const emit = o => process.stdout.write(JSON.stringify(o) + "\n");
const check = (name, ok, detail = "") => emit({ check: name, ok: Boolean(ok), detail: String(detail).slice(0, 300) });
const probe = async (name, token) => { emit({ probe: name, token }); return (await next()).value; };

const cfg = await next();
const { chromium } = createRequire(resolve(cfg.modules, "package.json"))("playwright");
const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE || undefined });
const T = 30_000;

// A fresh browser profile that holds the node's sign-in cookie, as the owner's browser does.
async function owner() {
  const context = await browser.newContext({ baseURL: cfg.url });
  const page = await context.newPage();
  page.setDefaultTimeout(T);
  const code = cfg.codes.shift();
  if (!code) throw new Error("no login code left");
  await page.goto(`/login?code=${code}`);
  return { context, page };
}

// One request straight to the accounts service: what the product left behind, not what a page says.
async function accounts(path, fields) {
  const r = await fetch(cfg.accounts + path, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams(fields),
  });
  return { status: r.status, body: await r.json().catch(() => ({})) };
}
const grant = (user, password, machine = "") => accounts("/oauth/token", { grant_type: "password", username: user, password, client_id: "ragon-web", ...(machine ? { machine } : {}) });
const refreshGrant = token => accounts("/oauth/token", { grant_type: "refresh_token", refresh_token: token, client_id: "ragon-web" });
const stored = (page, key) => page.evaluate(k => localStorage.getItem(k), key);
const hidden = (page, id) => page.evaluate(i => document.getElementById(i).hidden, id);
const message = page => page.evaluate(() => (document.getElementById("message") || document.getElementById("status")).textContent);
const answers = page => {
  const seen = [];
  page.on("response", r => { if (r.url().includes("/api/admin/v1/")) seen.push({ method: r.request().method(), path: new URL(r.url()).pathname, status: r.status() }); });
  return seen;
};

async function signInPage(page, who, password) {
  await page.fill("#username", who);
  await page.fill("#password", password);
  await page.click("#do-signin");
}

// The sign-in page at "/": the one way a browser gets the UI (its cookie) besides the page's tokens.
async function signInUi(page, who, password) {
  await page.goto("/");
  await page.waitForSelector("#signin-form", { state: "visible" });
  await signInPage(page, who, password);
  await page.waitForSelector("#signin-form", { state: "detached" });
}

// After a wrong password the accounts service holds that account back for a second (the delay doubles
// with each further one), so even the right password typed at once is refused.
const RETRY_WAIT_MS = 1500;

const scenarios = {
  async forge() {
    await probe("serve:ann");
    const context = await browser.newContext({ baseURL: cfg.url });
    try {
      const page = await context.newPage();
      page.setDefaultTimeout(T);
      await signInUi(page, cfg.ann.name, cfg.ann.password);
      await page.goto("/forge/user/oauth2/ragon");
      await page.getByRole("link", { name: "Allow", exact: true }).click();
      await page.waitForURL(url => url.origin === cfg.url && url.pathname === "/forge/");
      await page.getByText("Fixture member dashboard", { exact: true }).waitFor();
      await page.reload();
      await page.getByText("Fixture member dashboard", { exact: true }).waitFor();
      check("7 the Forge session survives the cross-site callback and reload", true);
    } finally {
      await context.close();
    }
    // Without a sign-in the callback page asks once more, then stays: it never loops.
    const stranger = await browser.newContext({ baseURL: cfg.url });
    try {
      const page = await stranger.newPage();
      const asked = [];
      page.on("request", r => { if (r.isNavigationRequest()) asked.push(r.url()); });
      await page.goto("/forge/user/oauth2/ragon/callback?state=stranger&code=sample");
      await page.waitForTimeout(2000);
      check("7 a signed-out callback asks exactly once more and stays", asked.length === 2 &&
        (await page.textContent("p")).includes("Sign in to Ragon in this browser"), asked.length);
    } finally {
      await stranger.close();
    }
  },

  // Row 54: the Account page's own form, a wrong then the right password.
  async account() {
    // A `/login` code gives a phone bridge's session, which opens no page of the UI: a person signs
    // in with their password on the root page, and that browser then opens Account.
    const context = await browser.newContext({ baseURL: cfg.url });
    const page = await context.newPage();
    page.setDefaultTimeout(T);
    await page.goto("/");
    await signInPage(page, cfg.ann.name, cfg.ann.password);
    await page.waitForFunction(() => localStorage.getItem("ragon.account.token") && !document.getElementById("do-signin"));
    await page.goto("/account");
    await page.waitForSelector("#signed-in:not([hidden])");
    check("54 a browser signed in on the root page opens Account", true);
    // The page's own form is for a signed-in browser that no longer holds the session's tokens.
    await page.evaluate(() => ["ragon.session", "ragon.account.token", "ragon.account.refresh"].forEach(k => localStorage.removeItem(k)));
    const seen = answers(page);
    await page.reload();
    await page.waitForSelector("#signin:not([hidden])");
    await page.fill("#username", cfg.ann.name);
    await page.fill("#password", "wrong-" + cfg.ann.password);
    await page.click("#signin button[type=submit], #signin input[type=submit]");
    await page.waitForSelector("#status.error");
    check("54 a wrong password is refused on the Account page", seen.some(r => r.path === "/api/admin/v1/account/token" && r.status === 400) &&
      await hidden(page, "signed-in") && !(await stored(page, "ragon.account.token")), await message(page));
    await page.waitForTimeout(RETRY_WAIT_MS);
    await page.fill("#username", cfg.ann.name);
    await page.fill("#password", cfg.ann.password);
    await page.click("#signin button[type=submit], #signin input[type=submit]");
    await page.waitForSelector("#signed-in:not([hidden])");
    const token = await stored(page, "ragon.account.token");
    const refresh = await stored(page, "ragon.account.refresh");
    check("54 the Account page signed in through the shipped route and holds both tokens", token && refresh, JSON.stringify(seen));
    check("54 the page lists the signed-in account", (await page.textContent("#identity-rows")).includes(cfg.ann.name));
    const me = await fetch(cfg.accounts + "/ragon/v1/users/me", { headers: { Authorization: "Bearer " + token } }).then(r => r.json());
    check("54 the token the page holds is the accounts service's own session for the user", me.username === cfg.ann.name, JSON.stringify(me).slice(0, 120));
    const keys = await page.evaluate(() => fetch("/api/admin/v1/account/keys", { headers: { Authorization: "Bearer " + localStorage.getItem("ragon.account.token") } }).then(r => r.status));
    check("54 the key list loads for the new session", keys === 200, keys);
    // Row 57: Sign out ends that session at the service.
    await page.click("#signout");
    await page.waitForSelector("#signin:not([hidden])");
    check("57 Sign out clears the page's tokens", !(await stored(page, "ragon.account.refresh")));
    const after = await refreshGrant(refresh);
    check("57 the accounts service no longer honours the signed-out refresh token", after.status >= 400, after.status);
    await context.close();
  },

  // Rows 55 and 59: /signin, a refusal, the forced replacement, a reload that refreshes.
  async signin() {
    const { context, page } = await owner();
    await page.goto("/signin");
    await page.waitForSelector("#signin:not([hidden])");
    await signInPage(page, cfg.ann.name, "wrong-" + cfg.ann.password);
    await page.waitForFunction(() => document.getElementById("message").className === "bad");
    check("55 a wrong password is refused and the form stays", !(await hidden(page, "signin")), await message(page));
    await page.waitForTimeout(RETRY_WAIT_MS);
    // The forced replacement belongs to another account than the one this server serves: the
    // node serves `cat` for this step.
    await probe("serve:cat");
    await signInPage(page, cfg.cat.name, cfg.cat.one_time);
    await page.waitForSelector("#new-password-row:not([hidden])");
    check("55 an administrator-issued password asks for a replacement", true, await message(page));
    await page.fill("#new-password", cfg.cat.new_password);
    await page.click("#do-signin");
    await page.waitForSelector("#done:not([hidden])");
    const replaced = await grant(cfg.cat.name, cfg.cat.new_password);
    check("55 the replacement password the form sent is the account's password now", replaced.status === 200, replaced.status);
    check("55 the one-time password no longer signs in", (await grant(cfg.cat.name, cfg.cat.one_time)).status >= 400);
    await page.click("#do-logout");
    await page.waitForSelector("#signin:not([hidden])");
    await probe("serve:ann");

    const seen = answers(page);
    await signInPage(page, cfg.ann.name, cfg.ann.password);
    await page.waitForSelector("#done:not([hidden])");
    const first = JSON.parse(await stored(page, "ragon.session"));
    check("55 sign-in attached the session to the server", seen.some(s => s.path.endsWith("/access/session") && s.status === 200), JSON.stringify(seen));
    check("55 the server holds the signed-in session", (await probe("has_session")) === true);
    // Rotate once through the app-server callback before reopening the page. The saved browser
    // grant is now one rotation behind. The node must use its current grant and attach the result.
    check("61 the app-server refreshed the active handoff", (await probe("app_refreshed")) === true);
    check("61 the app-server received the existing handoff before reload", (await probe("watch_attach")) === true);
    // Row 59: reopen the page: it refreshes the saved session and attaches the successor.
    await page.reload();
    await page.waitForSelector("#done:not([hidden])");
    const second = JSON.parse(await stored(page, "ragon.session"));
    check("59 the reopened page holds a rotated refresh token", second.refresh_token && second.refresh_token !== first.refresh_token);
    check("61 reopening /signin attaches the browser's exact refreshed access token and account",
      (await probe("attached_successor", second.access_token)) === true);
    await page.reload();
    await page.waitForSelector("#done:not([hidden])");
    const third = JSON.parse(await stored(page, "ragon.session"));
    check("59 a second reopen rotates the token again and stays signed in", third.refresh_token && third.refresh_token !== second.refresh_token && third.refresh_token !== first.refresh_token);
    check("59 the reopened page attached the successor to the server", seen.filter(s => s.path.endsWith("/access/session") && s.status === 200).length >= 2 && (await probe("has_session")) === true, JSON.stringify(seen));
    const me = await fetch(cfg.accounts + "/ragon/v1/users/me", { headers: { Authorization: "Bearer " + third.access_token } }).then(r => r.json());
    check("59 the browser and the server agree on the live account", me.username === cfg.ann.name);
    // Admin's shell needs its own browser-device cookie. Use a separate profile so that cookie
    // does not change the /signin app-server handoff path. Ask uses the /signin bearer so the
    // real Ask router keys its conversation to the same session the /signin button will end.
    const adminContext = await browser.newContext({ baseURL: cfg.url });
    const admin = await adminContext.newPage();
    admin.setDefaultTimeout(T);
    await signInUi(admin, cfg.ann.name, cfg.ann.password);
    await admin.evaluate(token => localStorage.setItem("ragon.account.token", token), third.access_token);
    await admin.goto("/?admin=dashboard");
    await admin.getByTestId("ask-open").click();
    await admin.getByTestId("ask-input").fill("How do I add a user?");
    await admin.getByTestId("ask-send").click();
    await admin.getByTestId("ask-reply").getByText("Use the Accounts page.", { exact: true }).waitFor();
    check("60 Ask Admin keeps the signed-in browser's answered turn",
      (await probe("ask_history_size", third.access_token)) === 1);

    // Wait for the real sign-out response before checking the two server-side effects.
    const signedOut = page.waitForResponse(r =>
      r.request().method() === "DELETE" && new URL(r.url()).pathname === "/api/admin/v1/access/session");
    await page.click("#do-logout");
    const result = await signedOut;
    check("60 /signin sign-out succeeds at the server", result.ok(), result.status());
    await page.waitForSelector("#signin:not([hidden])");
    check("58 Sign out closed the server's handoff", (await probe("has_session")) === false);
    check("58 the page dropped its session", (await stored(page, "ragon.session")) === null);
    check("60 /signin sign-out ended the Ask Admin conversation",
      (await probe("ask_history_size", third.access_token)) === 0);
    await adminContext.close();
    await context.close();
  },

  // Row 62 (needs the `signin` scenario's password replacement for cat): the Admin UI at "/" on the
  // owner's browser, signed in through /signin. A stored token the accounts service no longer honours
  // (expired, revoked) must give no Admin and no Admin data, no route may hand the browser the account
  // session the server holds, and a new password sign-in must bring Admin back; a signed-in non-admin
  // must not get Admin.
  async admin() {
    await probe("serve:ann");
    // Another browser signs in at /signin, which hands its session to the server: the account
    // session the server holds, which the browser under test must never receive.
    const holder = await owner();
    await holder.page.goto("/signin");
    await holder.page.waitForSelector("#signin:not([hidden])");
    await signInPage(holder.page, cfg.ann.name, cfg.ann.password);
    await holder.page.waitForSelector("#done:not([hidden])");
    const held = JSON.parse(await stored(holder.page, "ragon.session"));
    const { context, page } = await owner();
    await signInUi(page, cfg.ann.name, cfg.ann.password);
    // The Admin shell lists its areas; Ask alone does not.
    const adminUp = (pg, ms) => pg.waitForFunction(() => /Dashboard/.test(document.body.innerText) && /Audit/.test(document.body.innerText), null, { timeout: ms }).then(() => true, () => false);
    await page.goto("/?admin=dashboard");
    check("62 the owner's browser, signed in, opens Admin", await adminUp(page, T));

    // Each case leaves the browser its node cookie and dead tokens only. Check for the prompt
    // and rule out any credential handoff before entering a new password.
    const dead = "expired.token.value";
    const cases = [
      ["refused", "/ragon/v1/users/me", null],
      ["expired", "/api/admin/v1/access/refresh", { access_token: dead, refresh_token: dead, at: 0, expires: 0, device: true }],
    ];
    for (const [what, refusal, session] of cases) {
      // Leave Admin first, so that nothing of the signed-in page rewrites the storage.
      await page.goto("/pair.css");
      await page.evaluate(([token, saved]) => {
        localStorage.clear();
        localStorage.setItem("ragon.account.token", token);
        if (saved) localStorage.setItem("ragon.session", JSON.stringify(saved));
      }, [dead, session]);
      const seen = [];
      // A streamed answer never ends: its body is given up after a moment.
      const text = r => Promise.race([r.text().catch(() => ""), new Promise(done => setTimeout(done, 5_000, ""))]);
      const watch = r => seen.push({ path: new URL(r.url()).pathname, status: r.status(), body: text(r) });
      context.on("response", watch);
      const refused = page.waitForResponse(r => new URL(r.url()).pathname === refusal && r.status() >= 400).then(() => true, () => false);
      await page.goto("/");
      check(`62 the ${what} stored token is refused`, await refused, JSON.stringify(seen.map(r => [r.path, r.status])));
      const enterAdmin = page.getByRole("button", { name: "Admin", exact: true });
      const prompt = page.getByRole("link", { name: "Sign in with your Ragon account" });
      const chatVisible = await enterAdmin.waitFor({ timeout: 5000 }).then(async () => !(await prompt.isVisible()), () => false);
      check(`62 with the ${what} stored token chat stays open outside Admin`, chatVisible);
      if (chatVisible) await enterAdmin.click();
      else await page.goto("/?admin=dashboard");
      check(`62 with the ${what} stored token Admin stays closed`, !(await adminUp(page, 8_000)), await page.evaluate(() => document.body.innerText.replace(/\s+/g, " ").slice(0, 160)));
      await page.waitForTimeout(3000); // an Admin that did open has asked for its data by now
      context.off("response", watch);
      const data = seen.filter(r => r.path.startsWith("/api/admin/") && r.status < 300);
      check(`62 with the ${what} stored token no Admin data reaches the page`, data.length === 0, JSON.stringify(data.map(r => [r.path, r.status])));
      // The server still holds the session (or there would be nothing to hand out).
      check(`62 the server still holds its session (${what})`, (await probe("has_session")) === true);
      // The route that used to answer it, asked as the page would, with the node cookie.
      const old = await page.evaluate(() => fetch("/api/auth/browser-session", { cache: "no-store" }).then(async r => ({ status: r.status, body: await r.text() })));
      const bodies = [old.body, ...await Promise.all(seen.map(r => r.body))];
      const kept = await page.evaluate(() => Object.values(localStorage).join(" "));
      const got = [...bodies, kept, ...(await context.cookies()).map(c => c.value)].join(" ");
      // The held session's own tokens, and any other token-shaped value.
      const tokens = [held.access_token, held.refresh_token].filter(t => got.includes(t)).length +
        (got.match(/eyJ[\w-]+\.[\w-]+\.[\w-]+|"(?:access|refresh)_token"\s*:\s*"(?!expired\.token\.value)[^"]+/g) || []).length;
      check(`62 no route hands the browser the server's account session (${what})`, old.status >= 400 && tokens === 0, `browser-session=${old.status} tokens_seen=${tokens}`);

      const offered = await prompt.waitFor({ timeout: 5000 }).then(() => true, () => false);
      check(`62 with the ${what} stored token the page prompts for sign-in`, offered);
      if (!offered) continue;
      await page.getByRole("button", { name: "Back to chat" }).click();
      check(`62 leaving Admin with the ${what} stored token returns to chat`,
        await enterAdmin.waitFor({ timeout: 5000 }).then(async () => !(await prompt.isVisible()), () => false));
      await enterAdmin.click();
      await prompt.click();
      await page.waitForURL(url => url.pathname === "/signin");
      await page.waitForSelector("#signin:not([hidden])");
      await signInPage(page, cfg.ann.name, cfg.ann.password);
      await page.waitForSelector("#done:not([hidden])");
      const replacement = await stored(page, "ragon.account.token");
      check(`62 /signin replaces the ${what} stored token`, Boolean(replacement && replacement !== dead));
      await page.goto("/?admin=dashboard");
      check(`62 after /signin with the ${what} stored token Admin works again`, await adminUp(page, 8_000));
    }
    await context.close();
    await holder.context.close();

    // A signed-in non-administrator: the account is good, and Admin stays closed.
    const other = await owner();
    await probe("serve:cat");
    await signInUi(other.page, cfg.cat.name, cfg.cat.new_password);
    await other.page.goto("/?admin=dashboard");
    check("62 a signed-in non-administrator does not get Admin", !(await adminUp(other.page, 8_000)));
    await other.context.close();
  },

  // Row 56: the device form approves and denies for a waiting client.
  async device() {
    const { context, page } = await owner();
    await page.goto("/device");
    await page.waitForSelector("#signin:not([hidden])");
    await signInPage(page, cfg.ann.name, cfg.ann.password);
    await page.waitForSelector("#device:not([hidden])");
    const waiting = async () => {
      const r = await accounts("/oauth/device/code", { client_id: "ragon-e2e-device" });
      return r.body;
    };
    // The service asks a device client to wait its interval between polls (`slow_down` otherwise).
    const pause = () => new Promise(r => setTimeout(r, 5500));
    const poll = async code => { await pause(); return pollNow(code); };
    const pollNow = code => accounts("/oauth/token", { grant_type: "urn:ietf:params:oauth:grant-type:device_code", device_code: code.device_code, client_id: "ragon-e2e-device" });
    const approve = await waiting();
    check("56 the waiting client has no token before the decision", (await poll(approve)).status >= 400);
    await page.fill("#user-code", approve.user_code);
    await page.click("#do-approve");
    await page.waitForFunction(() => document.getElementById("request-info").textContent.length > 0);
    await page.click("#do-approve");
    await page.waitForFunction(() => /Approved/.test(document.getElementById("message").textContent));
    const granted = await poll(approve);
    const tokenPresent = Boolean(granted.body.access_token);
    check("56 Approve (check, then allow) gives the waiting client a session", granted.status === 200 && tokenPresent, `status=${granted.status} token_present=${tokenPresent}`);
    const deny = await waiting();
    await page.fill("#user-code", deny.user_code);
    await page.click("#do-deny");
    await page.waitForFunction(() => document.getElementById("message").textContent.length > 0 && document.getElementById("message").className === "ok");
    const denied = await poll(deny);
    check("56 Deny refuses the waiting client", denied.status >= 400 && denied.body.error === "access_denied", `status=${denied.status} token_present=${Boolean(denied.body.access_token)}`);
    await page.fill("#user-code", "ZZZZ-ZZZZ");
    await page.click("#do-approve");
    await page.waitForFunction(() => document.getElementById("message").className === "bad");
    check("56 an unknown code is refused on the page", true, await message(page));
    await context.close();
  },

  // The sign-in page keeps no password for the next person on the tab: not after the account name
  // changes, not after a sign-in, not after Sign out.
  async leftovers() {
    const { context, page } = await owner();
    const clear = async name => {
      const now = await page.evaluate(() => ({
        password: document.getElementById("password").value.length,
        newPassword: document.getElementById("new-password").value.length,
        rowShown: !document.getElementById("new-password-row").hidden,
      }));
      check(name, !now.password && !now.newPassword && !now.rowShown, JSON.stringify(now));
    };
    const askForNew = async () => {
      await page.goto("/signin");
      await page.waitForSelector("#signin:not([hidden])");
      await signInPage(page, cfg.dee.name, cfg.dee.one_time);
      await page.waitForSelector("#new-password-row:not([hidden])");
      await page.fill("#new-password", cfg.dee.new_password);
    };
    await probe("serve:dee");
    await askForNew();
    await page.fill("#username", cfg.ann.name);
    await clear("55 another account name clears both password fields and hides the new one");
    await askForNew();
    await page.click("#do-signin");
    await page.waitForSelector("#done:not([hidden])");
    await clear("55 a sign-in leaves no password in the form");
    await page.click("#do-logout");
    await page.waitForSelector("#signin:not([hidden])");
    await clear("58 Sign out leaves no password in the form");
    await probe("serve:ann");
    await context.close();
  },

  // Row 67: Account sessions: revoke one, revoke all, then delete the account. The accounts service judges each
  // step: a revoked refresh token, a password that no longer signs in. No detail prints an answer's tokens.
  async sessions() {
    const dan = cfg.dan;
    const outcome = r => `status=${r.status} error=${r.body.error || "none"}`;
    const refused = r => r.status === 400 && r.body.error === "invalid_grant";
    const listed = access => fetch(cfg.accounts + "/ragon/v1/users/me/sessions", { headers: { Authorization: "Bearer " + access } })
      .then(async r => (await r.json().catch(() => ({}))).sessions || []);
    const own = async access => ((await listed(access)).find(s => s.current) || {}).id;
    const open = async machine => {
      const { body } = await grant(dan.name, dan.password, machine);
      return { refresh: body.refresh_token, id: body.access_token && await own(body.access_token) };
    };
    const deletes = tail => page.waitForResponse(r => r.request().method() === "DELETE" && new URL(r.url()).pathname.endsWith(tail));
    // The node serves dan for this row: only the served account's browser opens the pages of the UI.
    await probe("serve:dan");
    const context = await browser.newContext({ baseURL: cfg.url });
    const page = await context.newPage();
    page.setDefaultTimeout(T);
    const a = await open("box-a");
    const b = await open("box-b");
    check("67 two other sessions of the account exist at the service", a.refresh && b.refresh && a.id && b.id && a.id !== b.id, `${a.id} ${b.id}`);
    await signInUi(page, dan.name, dan.password);
    await page.waitForFunction(() => localStorage.getItem("ragon.account.token"));
    await page.goto("/account");
    await page.waitForSelector("#signed-in:not([hidden])");
    const mine = await own(await stored(page, "ragon.account.token"));
    check("67 the browser holds a session of its own", mine && ![a.id, b.id].includes(mine), mine);

    // Revoke one: box-b's row, neither the first of the others nor this browser's.
    const rows = page.locator("#sessions tr");
    await rows.filter({ hasText: "box-a" }).waitFor();
    const revoked = page.waitForResponse(r => r.request().method() === "DELETE" && /\/account\/sessions\/\d+$/.test(new URL(r.url()).pathname));
    await rows.filter({ hasText: "box-b" }).locator("button").click();
    const one = await revoked;
    check("67 Revoke on box-b's row names box-b's session and succeeds", one.ok() && new URL(one.url()).pathname.endsWith(`/${b.id}`), `${one.status()} ${new URL(one.url()).pathname}`);
    await rows.filter({ hasText: "box-b" }).waitFor({ state: "detached" });
    const bGone = await refreshGrant(b.refresh);
    check("67 the revoked session has ended at the service", refused(bGone), outcome(bGone));
    const aStill = await refreshGrant(a.refresh);
    check("67 the other session goes on", aStill.status === 200 && aStill.body.refresh_token, outcome(aStill));
    const left = await listed(await stored(page, "ragon.account.token"));
    check("67 the service lists this browser and box-a, not box-b", [mine, a.id].every(id => left.some(s => s.id === id)) && !left.some(s => s.id === b.id), left.map(s => s.id).join(" "));

    // Revoke all, through the page's confirmation.
    const browserRefresh = await stored(page, "ragon.account.refresh");
    await page.click("#revoke-all");
    const all = deletes("/account/sessions");
    await page.click("#revoke-all-confirm");
    const allStatus = (await all).status();
    check("67 Revoke all is accepted", allStatus === 200, allStatus);
    const signedOut = await page.waitForSelector("#signin:not([hidden])").then(() => true, () => false);
    check("67 Revoke all signs this browser out", signedOut);
    check("67 Revoke all leaves no refresh token in this browser", !(await stored(page, "ragon.account.refresh")));
    const aGone = await refreshGrant(aStill.body.refresh_token);
    check("67 Revoke all ended the other session", refused(aGone), outcome(aGone));
    const browserGone = await refreshGrant(browserRefresh);
    check("67 Revoke all ended this browser's session", Boolean(browserRefresh) && refused(browserGone), outcome(browserGone));

    // Delete the disposable account while another session of it is open.
    await page.fill("#username", dan.name);
    await page.fill("#password", dan.password);
    await page.click("#signin button[type=submit], #signin input[type=submit]");
    await page.waitForSelector("#signed-in:not([hidden])");
    const lastRefresh = await stored(page, "ragon.account.refresh");
    const c = await open("box-c");
    check("67 the second sign-in stored a new refresh token", lastRefresh && lastRefresh !== browserRefresh);
    check("67 the account has two open sessions before it is deleted", lastRefresh && c.refresh && c.id);
    const reloaded = page.waitForResponse(r => r.request().method() === "GET" && new URL(r.url()).pathname === "/account").catch(() => null);
    const account = deletes("/account");
    await page.fill("#delete-confirm", dan.name);
    await page.click("#delete-form button[type=submit], #delete-form input[type=submit]");
    const accountStatus = (await account).status();
    check("67 the deletion of the account is accepted", accountStatus === 200, accountStatus);
    // It ends the browser's own cookie too: the page loads again and is refused.
    const again = (await reloaded)?.status();
    check("67 the deleted account's browser no longer opens Account", again === 401, again);
    const dead = await grant(dan.name, dan.password);
    check("67 the deleted account cannot sign in", refused(dead), outcome(dead));
    for (const [whose, refresh] of [["this browser's", lastRefresh], ["the other", c.refresh]]) {
      const gone = await refreshGrant(refresh);
      check(`67 ${whose} session ended with the account`, Boolean(refresh) && refused(gone), outcome(gone));
    }
    await probe("serve:ann");
    await context.close();
  },
};

const wanted = (process.argv.find(a => a.startsWith("--scenarios=")) || "").slice(12).split(",").filter(Boolean);
let failed = false;
try {
  for (const [name, run] of Object.entries(scenarios)) {
    if (wanted.length && !wanted.includes(name)) continue;
    try { await run(); } catch (e) { failed = true; check(`scenario ${name} ran to its end`, false, e.message); }
  }
} finally {
  await browser.close();
}
emit({ done: true, failed });
process.exit(0);
