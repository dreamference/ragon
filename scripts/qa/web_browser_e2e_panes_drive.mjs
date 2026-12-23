#!/usr/bin/env node
// Real-browser driver for TG15-3 (ragon-rs/web/tests/browser_e2e.rs, tracker #257):
// signs in through the root password form (`/`), creates an invitation on the Accounts pane
// (`/?admin=accounts`) and verifies the redeemed account in server state and on the pane, then
// mints a scoped Admin API key on the Keys pane (`/?admin=keys`), verifies it in server state
// and against the live Admin API, revokes it from the Keys pane, and verifies it is refused.
// Never prints or logs secret values, tokens or passwords.
import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import { resolve } from "node:path";

const reader = createInterface({ input: process.stdin });
const lines = reader[Symbol.asyncIterator]();
const next = async () => JSON.parse((await lines.next()).value);
const emit = o => process.stdout.write(JSON.stringify(o) + "\n");
const check = (name, ok, detail = "") =>
  emit({ check: name, ok: Boolean(ok), detail: String(detail).slice(0, 300) });
const probe = async name => {
  emit({ probe: name });
  return (await next()).value;
};

const cfg = await next();
const { chromium } = createRequire(resolve(cfg.modules, "package.json"))("playwright");
const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM_EXECUTABLE || undefined,
});
const T = 30_000;

async function grant(user, password) {
  const r = await fetch(cfg.accounts + "/oauth/token", {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({
      grant_type: "password",
      username: user,
      password,
      client_id: "ragon-web",
    }),
  });
  return { status: r.status };
}

async function run() {
  const context = await browser.newContext({ baseURL: cfg.url });
  const page = await context.newPage();
  page.setDefaultTimeout(T);

  // Sign in as the served admin account on `/` (`locked-form.html` -> `ragon_browser_device_<session>` cookie).
  await page.goto("/");
  await page.waitForSelector("#signin-form");
  await page.fill("#username", cfg.ann.name);
  await page.fill("#password", cfg.ann.password);
  await Promise.all([
    page.waitForResponse(
      r => r.url().endsWith("/api/admin/v1/access/session") && r.status() === 200,
      { timeout: T },
    ),
    page.click("#do-signin"),
  ]);
  await page.waitForFunction(() => !document.getElementById("signin-form"), null, { timeout: T });

  const confirmDialog = async needPassword => {
    const dialog = page.locator("dialog.admin-dialog").last();
    await dialog.waitFor({ state: "visible", timeout: T });
    if (needPassword) {
      const box = dialog.locator("input[type=password]");
      await box.waitFor({ state: "visible", timeout: T });
      await box.fill(cfg.ann.password);
    }
    await dialog.locator(".dialog-buttons button").last().click();
  };

  // 1. Accounts pane: create an invitation, redeem it on the real store, verify server state & pane.
  await page.goto("/?admin=accounts");
  const createInvite = page.locator('[data-admin-control="accounts.create-invite"]');
  await createInvite.waitFor({ state: "visible", timeout: T });
  await createInvite.click();
  await page.waitForFunction(
    () => document.querySelectorAll("dialog.admin-dialog output").length > 0,
    null,
    { timeout: T },
  );
  const inviteOutputs = (await page.locator("dialog.admin-dialog output").allInnerTexts())
    .map(t => t.trim())
    .filter(Boolean);
  let code = inviteOutputs.find(t => !t.includes("/") && !/\s/.test(t));
  if (!code) {
    const link = inviteOutputs.find(t => t.includes("invite="));
    if (link) code = new URL(link).searchParams.get("invite") || "";
  }
  check("TG15-3 the Accounts pane created an invitation", Boolean(code), `outputs=${inviteOutputs.length}`);
  await page.locator("dialog.admin-dialog button").last().click();

  const redeemed = code ? await probe("redeem:" + code) : false;
  const storedUser = await probe("user:newbie");
  const signedIn = await grant("newbie", "newbie-first-password");
  check(
    "TG15-3 the invited account exists in server state",
    Boolean(redeemed && storedUser && storedUser.username === "newbie" && storedUser.role === "user" && signedIn.status === 200),
    `redeem=${redeemed} in_store=${Boolean(storedUser)} oauth_status=${signedIn.status}`,
  );

  await page.goto("/?admin=accounts");
  await page.locator('[data-admin-control="accounts-people.table"] tr[data-person="newbie"]').waitFor({
    state: "visible",
    timeout: T,
  });
  check("TG15-3 the Accounts pane lists the new account", true, "person=newbie");

  // 2. Keys pane: mint a scoped Admin API key with password step-up.
  await page.goto("/?admin=keys");
  const field = id => page.locator(`.admin-keys form [data-ask-id="admin.key.mint${id}"]`);
  await field(".name").waitFor({ state: "visible", timeout: T });
  await field(".name").fill("e2e-key");
  await field(".scope").selectOption("read");
  await field(".actions").selectOption(["cert.list"]);
  await field(".expires").fill("7d");
  await field("").click();
  await confirmDialog(true);

  await page.waitForFunction(
    () =>
      [...document.querySelectorAll("dialog.admin-dialog output")].some(
        o => o.textContent.trim().startsWith("sk-ragon-"),
      ),
    null,
    { timeout: T },
  );
  const keyOutputs = (await page.locator("dialog.admin-dialog output").allInnerTexts())
    .map(t => t.trim())
    .filter(t => t.startsWith("sk-ragon-"));
  const mintedKey = keyOutputs[keyOutputs.length - 1] || "";
  check("TG15-3 the Keys pane minted an API key", mintedKey.length > 20, `length=${mintedKey.length}`);
  await page.locator("dialog.admin-dialog button").last().click();

  const keyRow = page.locator('table.admin-keys-table tr[data-key-scope="admin"][data-key-status="active"]')
    .filter({ has: page.getByRole("rowheader", { name: "e2e-key", exact: true }) });
  await keyRow.waitFor({ state: "visible", timeout: T });

  const heldBefore = await probe("keys");
  check(
    "TG15-3 the server key store holds the minted key",
    heldBefore.memory.includes("e2e-key") && heldBefore.disk.includes("e2e-key"),
    `memory=${heldBefore.memory.length} disk=${heldBefore.disk.length}`,
  );

  const callAdminNodes = async () =>
    (
      await fetch(cfg.url + "/api/admin/v1/nodes", {
        headers: { Authorization: "Bearer " + mintedKey },
      })
    ).status;
  // Scoped Admin keys are resolved by the accounts service's Admin identity route.
  const callAccountsAdminIdentity = async () =>
    (
      await fetch(cfg.accounts + "/internal/admin/identity", {
        headers: { Authorization: "Bearer " + mintedKey },
      })
    ).status;

  const nodesBefore = await callAdminNodes();
  const identityBefore = await callAccountsAdminIdentity();
  check(
    "TG15-3 the minted key is accepted by ragon web and accounts",
    nodesBefore === 200 && identityBefore === 200,
    `nodes=${nodesBefore} accounts_admin_identity=${identityBefore}`,
  );

  // 3. Keys pane: revoke the minted key from its row menu and verify removal & refusal.
  const rowMenu = keyRow.locator("details.admin-row-menu");
  await rowMenu.locator("summary").click();
  await rowMenu.locator("button.danger-button").click();
  const revoke = needPassword => Promise.all([
    page.waitForResponse(
      r => r.request().method() === "POST" && r.url().endsWith("/admin-keys:revoke"),
      { timeout: T },
    ),
    confirmDialog(needPassword),
  ]);
  let [revoked] = await revoke(false);
  if (revoked.status() === 428) [revoked] = await revoke(true);
  if (!revoked.ok()) throw new Error(`The Keys pane could not revoke the key (HTTP ${revoked.status()}).`);
  await page.locator('.admin-keys > p[role="status"]').waitFor({ state: "visible", timeout: T });

  const stillListed = await page.evaluate(() =>
    [...document.querySelectorAll("table.admin-keys-table th[scope=row]")].some(
      cell => cell.textContent.trim() === "e2e-key",
    ),
  );
  const heldAfter = await probe("keys");
  check(
    "TG15-3 revoking the key from the Keys pane removes it from server state",
    !stillListed && !heldAfter.memory.includes("e2e-key") && !heldAfter.disk.includes("e2e-key"),
    `listed=${stillListed} memory=${heldAfter.memory.length} disk=${heldAfter.disk.length}`,
  );

  const nodesAfter = await callAdminNodes();
  const identityAfter = await callAccountsAdminIdentity();
  check(
    "TG15-3 the revoked key is refused by ragon web and accounts",
    nodesAfter === 404 && identityAfter === 401,
    `nodes=${nodesAfter} accounts_admin_identity=${identityAfter}`,
  );

  await context.close();
}

let failed = false;
try {
  await run();
} catch (error) {
  failed = true;
  check("scenario panes ran to its end", false, error?.message || String(error));
} finally {
  await browser.close();
}
emit({ done: true });
reader.close();
process.stdin.pause();
process.exitCode = Number(failed);
