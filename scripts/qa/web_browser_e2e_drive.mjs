#!/usr/bin/env node
// The page half of the browser end-to-end run (ragon-rs/web/tests/browser_e2e.rs): a real
// Chromium opens the shipped pages of a real `ragon web` server that talks to a real accounts
// service, submits their forms and checks what the accounts service and the server then hold.
// Nothing here answers for the product: every judgment reads the accounts service itself (a
// token grant, a refresh, a device grant) or asks the Rust test for the server's own state.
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
const probe = async name => { emit({ probe: name }); return (await next()).value; };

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

const scenarios = {
  // Row 54: the Account page's own form, a wrong then the right password.
  async account() {
    const { context, page } = await owner();
    const seen = answers(page);
    await page.goto("/account");
    await page.waitForSelector("#signin:not([hidden])");
    await page.fill("#username", cfg.ann.name);
    await page.fill("#password", "wrong-" + cfg.ann.password);
    await page.click("#signin button[type=submit], #signin input[type=submit]");
    await page.waitForSelector("#status.error");
    check("54 a wrong password is refused on the Account page", seen.some(r => r.path === "/api/admin/v1/account/token" && r.status === 400) &&
      await hidden(page, "signed-in") && !(await stored(page, "ragon.account.token")), await message(page));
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
    // Row 59: reopen the page: it refreshes the saved session and attaches the successor.
    await page.reload();
    await page.waitForSelector("#done:not([hidden])");
    const second = JSON.parse(await stored(page, "ragon.session"));
    check("59 the reopened page holds a rotated refresh token", second.refresh_token && second.refresh_token !== first.refresh_token);
    await page.reload();
    await page.waitForSelector("#done:not([hidden])");
    const third = JSON.parse(await stored(page, "ragon.session"));
    check("59 a second reopen rotates the token again and stays signed in", third.refresh_token && third.refresh_token !== second.refresh_token && third.refresh_token !== first.refresh_token);
    check("59 the reopened page attached the successor to the server", seen.filter(s => s.path.endsWith("/access/session") && s.status === 200).length >= 2 && (await probe("has_session")) === true, JSON.stringify(seen));
    const me = await fetch(cfg.accounts + "/ragon/v1/users/me", { headers: { Authorization: "Bearer " + third.access_token } }).then(r => r.json());
    check("59 the browser and the server agree on the live account", me.username === cfg.ann.name);
    // Row 58: Sign out closes the handoff.
    await page.click("#do-logout");
    await page.waitForSelector("#signin:not([hidden])");
    await page.waitForTimeout(500);
    check("58 Sign out closed the server's handoff", (await probe("has_session")) === false);
    check("58 the page dropped its session", (await stored(page, "ragon.session")) === null);
    await context.close();
  },

  // Row 62 (needs the `signin` scenario's password replacement for cat): the Admin UI at "/" on the owner's browser, signed in through /signin. A stored
  // bearer the accounts service no longer honours (expired, revoked) must lead to a renewed
  // session or an explicit sign-in prompt, never to a page that silently has no Admin; a signed-in
  // non-admin must not get Admin.
  async admin() {
    const { context, page } = await owner();
    await probe("serve:ann");
    await page.goto("/signin");
    await page.waitForSelector("#signin:not([hidden])");
    await signInPage(page, cfg.ann.name, cfg.ann.password);
    await page.waitForSelector("#done:not([hidden])");
    // The Admin shell lists its areas; Ask alone does not.
    const adminUp = (pg, ms) => pg.waitForFunction(() => /Dashboard/.test(document.body.innerText) && /Audit/.test(document.body.innerText), null, { timeout: ms }).then(() => true, () => false);
    await page.goto("/?admin=dashboard");
    check("62 the owner's browser, signed in, opens Admin", await adminUp(page, T));
    // The page-held token is now one the accounts service refuses (expired or revoked).
    await page.evaluate(() => { localStorage.setItem("ragon.account.token", "expired.token.value"); });
    await page.goto("/?admin=dashboard");
    check("62 after the stored token is refused, Admin comes back (renewed from the node's session)", await adminUp(page, 15_000), (await page.evaluate(() => document.body.innerText.replace(/\s+/g, " ").slice(0, 160))));
    await context.close();

    // A signed-in non-administrator: the node hands out the session it holds, and Admin stays closed.
    const other = await owner();
    await probe("serve:cat");
    await other.page.goto("/signin");
    await other.page.waitForSelector("#signin:not([hidden])");
    await signInPage(other.page, cfg.cat.name, cfg.cat.new_password);
    await other.page.waitForSelector("#done:not([hidden])");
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

  // Row 67: Account sessions. Revoke one, revoke all, then delete the account; the accounts service
  // judges each step (a revoked refresh token, a password that no longer signs in).
  async sessions() {
    const { context, page } = await owner();
    const dan = cfg.dan;
    const bearer = access => fetch(cfg.accounts + "/ragon/v1/users/me/sessions", { headers: { Authorization: "Bearer " + access } })
      .then(async r => ({ status: r.status, list: (await r.json().catch(() => ({}))).sessions || [] }));
    const refused = r => r.status === 400 && r.body.error === "invalid_grant";
    const open = async machine => {
      const g = await grant(dan.name, dan.password, machine);
      const mine = (await bearer(g.body.access_token)).list.find(s => s.current);
      return { refresh: g.body.refresh_token, access: g.body.access_token, id: mine && mine.id, machine };
    };
    const a = await open("box-a");
    const b = await open("box-b");
    check("67 two more sessions of the account exist at the service, with distinct ids", a.refresh && b.refresh && a.id && b.id && a.id !== b.id, `${a.id} ${b.id}`);
    await page.goto("/account");
    await page.waitForSelector("#signin:not([hidden])");
    await page.fill("#username", dan.name);
    await page.fill("#password", dan.password);
    await page.click("#signin button[type=submit], #signin input[type=submit]");
    await page.waitForSelector("#signed-in:not([hidden])");
    const browserRefresh = await stored(page, "ragon.account.refresh");
    const browserAccess = await stored(page, "ragon.account.token");
    const mineAtService = browserAccess ? (await bearer(browserAccess)).list.find(s => s.current) : null;
    check("67 the browser holds a real credential for its own session", browserRefresh && browserAccess && mineAtService && ![a.id, b.id].includes(mineAtService.id), JSON.stringify(mineAtService));
    const rows = () => page.locator("#sessions tr");
    await page.waitForFunction(() => document.querySelectorAll("#sessions tr").length >= 3);
    const before = await rows().count();
    // Revoke one: the row of box-b (not the first noncurrent row, not this browser's).
    const delete1 = page.waitForRequest(r => r.method() === "DELETE" && /\/account\/sessions\/\d+$/.test(new URL(r.url()).pathname));
    await page.locator("#sessions tr", { hasText: "box-b" }).locator("button").click();
    const sentId = Number((await delete1).url().match(/(\d+)$/)[1]);
    await page.waitForFunction(n => document.querySelectorAll("#sessions tr").length === n - 1, before);
    check("67 the page's Revoke on the box-b row asked for exactly the service's session id of box-b", sentId === b.id, `${sentId} vs ${b.id}`);
    const bGone = await refreshGrant(b.refresh);
    check("67 the revoked session's credential is refused with invalid_grant", refused(bGone), JSON.stringify(bGone));
    const aStill = await refreshGrant(a.refresh);
    check("67 the other session's credential is still honoured", aStill.status === 200 && aStill.body.refresh_token, aStill.status);
    const left = aStill.status === 200 ? (await bearer(aStill.body.access_token)).list.map(s => s.id) : [];
    check("67 the service lists this browser's session and box-a, not box-b", left.includes(mineAtService && mineAtService.id) && left.includes(a.id) && !left.includes(b.id), JSON.stringify(left));
    check("67 this browser's own session is still signed in", !(await hidden(page, "signed-in")));
    // Revoke all, through the confirmation dialog.
    await page.click("#revoke-all");
    await page.click("#revoke-all-confirm");
    await page.waitForSelector("#signin:not([hidden])");
    const aGone = await refreshGrant(aStill.body.refresh_token || "none");
    const browserGone = await refreshGrant(browserRefresh || "none");
    check("67 revoking all: the remaining session is refused with invalid_grant", refused(aGone), JSON.stringify(aGone));
    check("67 revoking all: this browser's own credential is refused with invalid_grant", Boolean(browserRefresh) && refused(browserGone), JSON.stringify(browserGone));
    // Delete the disposable account.
    await page.fill("#username", dan.name);
    await page.fill("#password", dan.password);
    await page.click("#signin button[type=submit], #signin input[type=submit]");
    await page.waitForSelector("#signed-in:not([hidden])");
    const lastRefresh = await stored(page, "ragon.account.refresh");
    await page.fill("#delete-confirm", dan.name);
    await page.click("#delete-form button[type=submit], #delete-form input[type=submit]");
    await page.waitForSelector("#signin:not([hidden])");
    const deadGrant = await grant(dan.name, dan.password);
    check("67 the deleted account can no longer sign in (invalid_grant)", refused(deadGrant), JSON.stringify(deadGrant));
    const deadRefresh = await refreshGrant(lastRefresh || "none");
    check("67 the credential that signed in just before the deletion is refused with invalid_grant", Boolean(lastRefresh) && refused(deadRefresh), JSON.stringify(deadRefresh));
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
