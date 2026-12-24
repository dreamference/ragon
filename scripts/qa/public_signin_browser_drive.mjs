#!/usr/bin/env node
// The page half of the public front's browser run (ragon-rs/web/tests/public_browser.rs, audit row
// 74): a real Chromium opens https://<name>/ over TLS through the test's forwarder and judges what it
// is served. Nothing here answers for the product; the name is mapped to loopback, never resolved.
//
//   stdin  one line: {name, port, modules, leaf (PEM), authority, accounts (URL), ann, cat, bob, chromium?}
//   stdout one JSON line per observation: {check, ok, detail?}, then {done: true}.
import { createHash, X509Certificate } from "node:crypto";
import { createRequire } from "node:module";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";

const emit = o => process.stdout.write(JSON.stringify(o) + "\n");
const check = (name, ok, detail = "") => emit({ check: name, ok: Boolean(ok), detail: String(detail).slice(0, 300) });

const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const cfg = JSON.parse((await lines.next()).value);
const { chromium } = createRequire(resolve(cfg.modules, "package.json"))("playwright");
const origin = `https://${cfg.name}`;
const T = 30_000;

// Chromium accepts the staging leaf by its key only (the test authority is in no trust store); any
// other certificate still fails. The flag is honoured only with a profile folder of its own.
const spki = createHash("sha256").update(new X509Certificate(cfg.leaf).publicKey.export({ type: "spki", format: "der" })).digest("base64");
const profile = mkdtempSync(join(tmpdir(), "public-browser-profile-"));
const context = await chromium.launchPersistentContext(profile, {
  executablePath: cfg.chromium || undefined,
  headless: true,
  ignoreHTTPSErrors: false,
  args: [`--host-resolver-rules=MAP ${cfg.name} 127.0.0.1:${cfg.port}`, `--ignore-certificate-errors-spki-list=${spki}`],
});
const page = context.pages()[0] || (await context.newPage());
page.setDefaultTimeout(T);
const status = () => page.evaluate(() => document.getElementById("status")?.textContent || "");
const cookie = async () => (await context.cookies(origin)).find(c => c.name === "__Host-ragon_session");
const fetchStatus = path => page.evaluate(async p => (await fetch(p, { credentials: "same-origin" })).status, path);
const sleep = ms => new Promise(done => setTimeout(done, ms));
// A sign-in on the LAN, straight at the accounts service (the node's own source).
const lanGrant = (name, password) => fetch(`${cfg.accounts}/oauth/token`, {
  method: "POST",
  headers: { "Content-Type": "application/x-www-form-urlencoded" },
  body: new URLSearchParams({ grant_type: "password", username: name, password, client_id: "ragon-web" }),
});
const lanRevoke = token => fetch(`${cfg.accounts}/oauth/revoke`, {
  method: "POST",
  headers: { "Content-Type": "application/x-www-form-urlencoded" },
  body: new URLSearchParams({ token, client_id: "ragon-web" }),
});

async function submit(who, password) {
  await page.fill("#username", who);
  await page.fill("#password", password);
  await Promise.all([page.waitForResponse(r => r.url() === `${origin}/auth/login`), page.click("#submit")]);
}

try {
  // A route before sign-in is refused, with nothing in the answer.
  for (const path of ["/auth/sessions", "/api/airgapped", "/api/monitor/notices", "/index.html"]) {
    const r = await page.goto(origin + path);
    const body = await r.text();
    check(`before sign-in ${path} is refused`, r.status() === 401 && body === "", `status=${r.status()} bytes=${body.length}`);
  }

  // The address leads to the sign-in page, served with the staging certificate.
  const first = await page.goto(origin + "/");
  check("sign-in page at the address", new URL(page.url()).pathname === "/auth/signin" && (await page.locator("form#signin").count()) === 1,
    `url=${page.url()} status=${first.status()}`);
  const tls = await first.securityDetails();
  check("certificate is the staging leaf of the test authority", tls && tls.subjectName === cfg.name && tls.issuer === cfg.authority,
    JSON.stringify(tls));
  const leaked = (await page.content()).includes(cfg.name) || (await page.content()).toLowerCase().includes("version");
  check("sign-in page names nothing of the node", !leaked);

  // A wrong password fails and leaves no session.
  await submit(cfg.ann.name, cfg.ann.password + "-wrong");
  await page.waitForFunction(() => document.getElementById("status").textContent !== "");
  check("wrong password fails", new URL(page.url()).pathname === "/auth/signin" && /failed/i.test(await status()) && !(await cookie()),
    `url=${page.url()} status=${await status()}`);

  // An account that must change its password does not sign in from the internet.
  await page.fill("#password", "");
  await page.evaluate(() => { document.getElementById("status").textContent = ""; });
  await submit(cfg.cat.name, cfg.cat.one_time);
  await page.waitForFunction(() => document.getElementById("status").textContent !== "");
  check("must change: refused like a wrong password", new URL(page.url()).pathname === "/auth/signin" && !(await cookie()), await status());

  // Another account's correct password: this node serves one account only.
  await page.fill("#password", "");
  await page.evaluate(() => { document.getElementById("status").textContent = ""; });
  await submit(cfg.bob.name, cfg.bob.password);
  await page.waitForFunction(() => document.getElementById("status").textContent !== "");
  // The password itself is right: the accounts service grants it.
  const direct = await fetch(`${cfg.accounts}/oauth/token`, {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({ grant_type: "password", username: cfg.bob.name, password: cfg.bob.password, client_id: "ragon-web" }),
  });
  check("another account: refused like a wrong password though the accounts service grants it",
    direct.status === 200 && new URL(page.url()).pathname === "/auth/signin" && !(await cookie()), `direct=${direct.status} ${await status()}`);

  // The served account signs in and reaches the app.
  await submit(cfg.ann.name, cfg.ann.password);
  await page.waitForURL(`${origin}/`);
  const held = await cookie();
  check("signed in: a Secure, HttpOnly session cookie", held && held.secure && held.httpOnly, JSON.stringify(held && { secure: held.secure, httpOnly: held.httpOnly, sameSite: held.sameSite }));
  const app = await page.goto(origin + "/");
  check("app: the address serves the node's page to the session", app.status() === 200 && new URL(page.url()).pathname === "/" && (await page.locator("form#signin").count()) === 0,
    `status=${app.status()} url=${page.url()} title=${await page.title()}`);
  const api = await fetchStatus("/api/airgapped");
  check("app: an API route of the node's router answers the session", api === 200, `status=${api}`);
  const sessions = await page.evaluate(async () => {
    const r = await fetch("/auth/sessions", { credentials: "same-origin" });
    return { status: r.status, body: r.ok ? await r.json() : null };
  });
  check("app: the session is listed as current", sessions.status === 200 && sessions.body.sessions.some(s => s.current), JSON.stringify(sessions).slice(0, 200));

  // A password change on the LAN ends the internet session (PW-31), within the check interval.
  const fresh = cfg.ann.password + "-changed-on-the-lan";
  const owner = await (await lanGrant(cfg.ann.name, cfg.ann.password)).json();
  const changed = await fetch(`${cfg.accounts}/ragon/v1/users/me/password`, {
    method: "POST",
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${owner.access_token}` },
    body: JSON.stringify({ current: cfg.ann.password, new: fresh }),
  });
  await sleep(5500);
  const ended = await fetchStatus("/api/airgapped");
  check("a password change on the LAN ends the internet session", changed.ok && ended === 401, `change=${changed.status} api=${ended}`);
  if (owner.refresh_token) await lanRevoke(owner.refresh_token);
  await page.goto(origin + "/auth/signin");
  await submit(cfg.ann.name, fresh);
  await page.waitForURL(`${origin}/`);
  check("signed in again with the new password", (await fetchStatus("/api/airgapped")) === 200);

  // A refused sign-out keeps the page, says so, and leaves the session alive.
  await page.goto(origin + "/auth/signout");
  await page.route(`${origin}/auth/logout`, route => route.fulfill({ status: 429, body: "" }));
  await Promise.all([page.waitForResponse(r => r.url() === `${origin}/auth/logout`), page.click("#submit")]);
  await sleep(300);
  const refused = await status();
  const stillIn = await fetchStatus("/api/airgapped");
  check("sign-out refused (429): the page stays, says so, and the session is alive",
    new URL(page.url()).pathname === "/auth/signout" && /try again/i.test(refused) && stillIn === 200 && Boolean(await cookie()),
    `url=${page.url()} status=${JSON.stringify(refused)} api=${stillIn}`);
  await page.unroute(`${origin}/auth/logout`);

  // Sign-out closes it, at the server too: the old cookie, put back, opens nothing.
  const kept = await cookie();
  await Promise.all([page.waitForURL(`${origin}/auth/signin`), page.click("#submit")]);
  await page.goto(origin + "/");
  const after = await fetchStatus("/auth/sessions");
  const apiAfter = await fetchStatus("/api/airgapped");
  check("signed out: the address leads to sign-in and the session is gone", new URL(page.url()).pathname === "/auth/signin" && after === 401 && apiAfter === 401 && !(await cookie()),
    `url=${page.url()} sessions=${after} api=${apiAfter}`);
  await context.addCookies([kept]);
  const replayed = await fetchStatus("/api/airgapped");
  check("signed out: the old session cookie is refused", Boolean(kept) && replayed === 401, `api=${replayed}`);
} catch (error) {
  check("driver", false, error && error.stack ? error.stack : error);
} finally {
  await context.close();
  rmSync(profile, { recursive: true, force: true });
  emit({ done: true });
}
