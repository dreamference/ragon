// Run with node --test src/admin/hosts.e2e.mjs from desktop/ui, with both UI and
// Electron development dependencies installed. Only the renderer runs.
import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createRequire } from "node:module";
import { createHash } from "node:crypto";
import { createServer } from "vite";

const { chromium } = createRequire(new URL("../../../electron/package.json", import.meta.url))("playwright");
let server, browser, cacheDir;
before(async () => {
  cacheDir = await mkdtemp(join(tmpdir(), "admin-renderer-"));
  server = await createServer({ cacheDir, server: { port: 0, hmr: false }, logLevel: "error" });
  await server.listen();
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE });
});
after(async () => {
  await browser?.close();
  await server?.close();
  if (cacheDir) await rm(cacheDir, { recursive: true, force: true });
});

for (const host of ["web", "electron"]) {
  test(`T15 in the ${host} renderer`, async () => {
    const page = await browser.newPage({ bypassCSP: true });
    page.setDefaultTimeout(25000);
    page.on("pageerror", error => console.error(error.message));
    // The dev renderer needs the refresh preamble; every backend answer is a fixture.
    const origin = new URL(server.resolvedUrls.local[0]).origin;
    let role = "user";
    let local = false;
    try {
      await page.route("**/*", route => {
        const url = new URL(route.request().url());
        if (url.origin !== origin) return route.abort();
        if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role, username: "sample-account" } });
        if (url.pathname === "/ragon/v1/info") return route.fulfill({ json: { accounts: false } });
        if (url.pathname === "/ragon/v1/setup") return route.fulfill({ json: { local } });
        if (/^\/(api|ragon)\//.test(url.pathname)) return route.abort();
        return route.continue();
      });
      await page.addInitScript(host => {
        window.ragonWindowType = host;
        localStorage.setItem("ragon.account.token", "sample-session");
        localStorage.setItem("ragon.prefs", JSON.stringify({ welcomed: true }));
        window.electronBridge = { async sendMessageFromView(message) {
          if (message.type === "prefs/read") return { welcomed: true };
          if (host === "web" && message.type === "work/start") return { started: true, served_model: null };
          if (message.type === "work/send") {
            const { id } = message.message;
            if (id !== undefined) window.postMessage({ channel: "work://message", payload: { id, result: { data: [] } } });
            return;
          }
          if (message.type === "account/state") return { reachable: true, accounts: !sessionStorage.getItem("sample-accounts-off"),
            signedIn: true, user: "sample-account", role: sessionStorage.getItem("sample-role") || "user",
            lang: "en", text: {}, local: sessionStorage.getItem("sample-local") === "true", apiKey: false };
          throw new Error("Mock host has no running services");
        } };
      }, host);
      await page.goto(`${origin}/?admin-preview`);
      const button = name => page.getByRole("button", { name, exact: true });
      if (host === "web") await button("Mode").waitFor();
      else await page.getByRole("heading", { name: "Starting Ragon…" }).waitFor();
      assert.equal(await button("Admin").count(), 0);
      async function changeRole(next) {
        role = next;
        await page.evaluate(role => {
          sessionStorage.setItem("sample-role", role);
          window.dispatchEvent(new Event("storage"));
        }, next);
      }
      await changeRole("admin");
      await button("Admin").click();
      await page.getByRole("heading", { name: "Dashboard on Primary" }).waitFor();
      await page.evaluate(() => { document.documentElement.dir = "rtl"; });
      const menu = await page.locator(".admin-shell aside").boundingBox();
      const content = await page.locator(".admin-shell main").boundingBox();
      assert.ok(menu.x > content.x);
      await page.getByLabel("Target node").selectOption("member");
      await button("Accounts").click();
      await page.getByText("This node offers no actions in this area.").waitFor();
      await page.getByLabel("Target node").selectOption("primary");
      await page.getByLabel("Account", { exact: true }).selectOption("sample-account");
      await button("Send reset link").click();
      const dialog = page.getByRole("dialog");
      await dialog.getByText("Send a reset link for sample-account on Primary and sign this account out on every device.").waitFor();
      assert.equal(await dialog.getByRole("button", { name: "Send reset link on Primary" }).isEnabled(), false);
      await dialog.getByLabel("Enter a sample password").fill("sample");
      await dialog.getByRole("button", { name: "Send reset link on Primary" }).click();
      await page.getByText("Reset link sent to sample-chat. It is never shown here.").waitFor();
      assert.equal(await page.getByText(/sample-reset-\w+/).count(), 0);
      // A once answer only where the spec gives one: the invite link, gone after Close.
      await page.getByLabel("Role", { exact: true }).selectOption("admin");
      await button("Invite person").click();
      await dialog.getByLabel("Enter a sample password").fill("sample");
      await dialog.getByRole("button", { name: "Invite person on Primary" }).click();
      await dialog.getByText("sample-invite-value").waitFor();
      await button("Close").click();
      assert.equal(await page.getByText("sample-invite-value").count(), 0);
      await page.setViewportSize({ width: 390, height: 800 });
      await page.getByRole("navigation", { name: "Areas" }).waitFor({ state: "detached" });
      await button("Areas").click();
      await button("Server").click();
      await page.getByLabel("Server port").fill("9000");
      await button("Stop server").locator("xpath=ancestor::section").getByText("Show command").click();
      await page.getByText("ragon-admin server stop --port 9000").waitFor();
      await button("Stop server").click();
      await dialog.getByText("Stop the model server on port 9000 on Primary. Running sessions will end.").waitFor();
      await dialog.getByText("Your connection to Primary will drop. The page reconnects when it is back.").waitFor();
      const box = await dialog.boundingBox();
      assert.equal(box.width, 390);
      assert.equal(box.height, 800);
      await dialog.getByRole("button", { name: "Stop server on Primary" }).click();
      await dialog.getByText("Stopping the sample server.").waitFor();
      await button("Cancel job").click();
      await button("Areas").click();
      await button("Jobs").click();
      await button("Stop server · Cancelled").waitFor();
      await page.getByLabel("Target node").selectOption("member");
      await button("Areas").click();
      await button("Server").click();
      await page.getByText("sample-member", { exact: true }).waitFor();
      for (const verb of ["Start", "Restart"]) {
        await button(`${verb} server`).click();
        await dialog.getByText(verb === "Start" ? "Start the model server on Member with its configured options."
          : "Restart the model server on Member with its configured options. Running sessions will end.").waitFor();
        await dialog.getByRole("button", { name: `${verb} server on Member`, exact: true }).click();
      }
      await page.getByText("The host safety check refused to load the model.").nth(1).waitFor();
      assert.equal(await page.getByText("The host safety check refused to load the model.").count(), 2);
      assert.equal(await dialog.count(), 0);
      await button("Areas").click();
      await button("Jobs").click();
      await page.getByText("No jobs for this node.").waitFor();
      await changeRole("user");
      await button("Admin").waitFor({ state: "detached" });
      assert.equal(await page.getByRole("heading", { name: "Jobs on Primary" }).count(), 0);
      // A remote accounts-off session stays hidden. The same session at the node
      // confirms danger by typing the selected node's name.
      async function accountsOff(atNode) {
        local = atNode;
        await page.evaluate(atNode => {
          localStorage.removeItem("ragon.account.token");
          sessionStorage.setItem("sample-accounts-off", "true");
          sessionStorage.setItem("sample-local", String(atNode));
          window.dispatchEvent(new Event("storage"));
        }, atNode);
      }
      await page.setViewportSize({ width: 1000, height: 800 });
      await accountsOff(false);
      assert.equal(await button("Admin").count(), 0);
      await accountsOff(true);
      await button("Admin").click();
      await button("Accounts").click();
      await page.getByLabel("Account", { exact: true }).selectOption("sample-account");
      await button("Send reset link").click();
      const confirm = dialog.getByRole("button", { name: "Send reset link on Primary" });
      await dialog.getByLabel("Type Primary to confirm.").fill("Member");
      assert.equal(await confirm.isEnabled(), false);
      await dialog.getByLabel("Type Primary to confirm.").fill("Primary");
      await confirm.click();
      await page.getByText("Reset link sent to sample-chat. It is never shown here.").waitFor();
      assert.equal(await page.getByText(/sample-reset-\w+/).count(), 0);
    } finally { await page.close(); }
  });
}

const PRIMARY = "11111111-1111-4111-8111-111111111111";
const MEMBER = "22222222-2222-4222-8222-222222222222";

const PRIMARY_BACKUP = "ragon-backup-20261130T023000Z.bak";
const MEMBER_BACKUP = "ragon-backup-20261201T041500Z.bak";

function syntheticAdmin() {
  const values = new Map([[PRIMARY, false], [MEMBER, false]]);
  const schedules = new Map([[PRIMARY, { every: "day", at: "02:30" }], [MEMBER, { every: "week", at: "04:15" }]]);
  const calls = [];
  const answer = message => {
    calls.push(message);
    const ok = body => ({ status: 200, body });
    switch (message.type) {
      case "admin/nodes":
        return ok({ primary: PRIMARY, nodes: [{ id: MEMBER, name: "Member" }, { id: PRIMARY, name: "Primary" }] });
      case "admin/catalogue":
        return ok({ actions: {
          "status": { risk: "read" }, "server.logs": { risk: "read" },
          "server.start": { risk: "risky", long: true }, "server.stop": { risk: "risky", long: true },
          "energy.show": { risk: "read" }, "quiet-hours.set": { risk: "change" },
          "labs.list": { risk: "read" }, "labs.set": { risk: "change" },
          "backup.status": { risk: "read" }, "backup.destinations": { risk: "read" },
          "backup.destination": { risk: "danger", noKey: true }, "backup.set": { risk: "change" },
          "backup.now": { risk: "change", long: true }, "backup.restore": { risk: "danger", long: true },
        } });
      case "admin/pick":
        assert.ok(values.has(message.node));
        assert.equal(message.list, "labs.list");
        return ok({ items: ["sample_switch"] });
      case "admin/stepUp":
        assert.equal(message.node, MEMBER);
        assert.equal(message.password, "sample-backup-admin-proof");
        assert.ok(["backup.destination", "backup.restore"].includes(message.action));
        return ok({ token: `sample-step-up:${message.action}:${message.inputsHash}` });
      case "admin/run": {
        assert.match(message.nonce, /^[a-f0-9-]{36}$/);
        assert.ok(values.has(message.node));
        if (message.action === "status") {
          assert.deepEqual(message.inputs, {});
          return ok({ ok: true, risk: "read", result: { ok: true, fields: {
            port: message.node === MEMBER ? 8001 : 8000, health: "ok", sessions: 1, holders: [message.node === MEMBER ? "member-holder" : "primary-holder"],
            tokens_per_sec: 33, mem_available_bytes: 2 ** 30, kv_pages_free: 256, kv_pages_total: 1024, queue: 2,
            requests: [{ prompt: "never-render-request-content" }],
          } } });
        }
        if (message.action === "server.logs") {
          assert.deepEqual(message.inputs, { lines: 30 });
          return ok({ ok: true, risk: "read", result: { ok: true, fields: {
            events: ["start", message.node === MEMBER ? "oom" : "restart", "never-render-request-content"],
          } } });
        }
        if (message.action === "energy.show") {
          assert.deepEqual(message.inputs, { node: MEMBER, period: "24h" });
          return ok({ ok: true, risk: "read", result: { ok: true, fields: {
            quiet_hours: { from: "21:00", to: "06:00" }, telemetry_unavailable: true,
          } } });
        }
        if (message.action === "quiet-hours.set") {
          assert.deepEqual(message.inputs, { node: MEMBER, from: "22:00", to: "06:00" });
          return ok({ ok: true, risk: "change", result: { ok: true, summary: "Quiet hours saved." } });
        }
        if (message.action === "backup.status") {
          const member = message.node === MEMBER;
          return ok({ ok: true, risk: "read", result: { ok: true, fields: {
            destination: member ? "member-share" : "this-node",
            fingerprint: member ? "sample-member-fingerprint" : "sample-primary-fingerprint",
            schedule: schedules.get(message.node),
            next: "", last: { ok: true, at: "2026-12-01T04:15:00Z", message: member ? "Member backup saved." : "Primary backup saved." },
            backups: [{ file: member ? MEMBER_BACKUP : PRIMARY_BACKUP, createdAt: "2026-12-01T04:15:00Z", verified: true }],
            key: "never-render-backup-key",
          }, once: { key: "never-render-backup-once" } } });
        }
        if (message.action === "backup.destinations") {
          assert.deepEqual(message.inputs, { node: message.node });
          const items = message.node === MEMBER ? ["this-node", "member-share"] : ["this-node", "primary-share"];
          return ok({ ok: true, risk: "read", result: { ok: true, fields: { node: message.node, items } } });
        }
        if (message.action === "backup.set") {
          assert.equal(message.node, MEMBER);
          assert.deepEqual(message.inputs, { at: "05:45", every: "week" });
          schedules.set(message.node, message.inputs);
          return ok({ ok: true, risk: "change", result: { ok: true, summary: "Schedule saved." } });
        }
        if (message.action === "backup.now") {
          assert.deepEqual(message.inputs, { nodes: [MEMBER] });
          assert.equal(message.node, MEMBER);
          return { status: 202, body: { ok: true, job: "sample-backup-job" } };
        }
        if (message.action === "backup.destination" || message.action === "backup.restore") {
          assert.equal(message.node, MEMBER);
          const hash = createHash("sha256").update(JSON.stringify(message.inputs)).digest("hex");
          if (message.stepUp !== `sample-step-up:${message.action}:${hash}`) {
            return { status: 428, body: { stepUp: "required", risk: "danger" } };
          }
          if (message.action === "backup.destination") {
            assert.deepEqual(message.inputs, { destination: "member-share", passphrase: "sample-backup-passphrase" });
            return { status: 403, body: { ok: false } };
          }
          assert.deepEqual(message.inputs, { backup: MEMBER_BACKUP });
          return { status: 202, body: { ok: true, job: "sample-restore-job" } };
        }
        if (message.action === "labs.list") {
          return ok({ ok: true, risk: "read", result: { ok: true, fields: {
            switches: [{ name: "sample_switch", on: values.get(message.node), effect: "Sample effect.", rollback: "Sample rollback." }],
          } } });
        }
        assert.equal(message.action, "labs.set");
        assert.deepEqual(message.inputs, { switch: "sample_switch", on: true });
        values.set(message.node, true);
        return ok({ ok: true, risk: "change", result: { ok: true, summary: "On", fields: {}, once: {} } });
      }
      default:
        throw new Error("Unexpected Admin message");
    }
  };
  return { answer, calls };
}

for (const host of ["web", "electron"]) {
  test(`T15 selected-node Admin transport and Backups in the ${host} renderer`, async () => {
    const page = await browser.newPage({ bypassCSP: true });
    const origin = new URL(server.resolvedUrls.local[0]).origin;
    const fixture = syntheticAdmin();
    page.setDefaultTimeout(25000);
    try {
      await page.exposeFunction("answerAdmin", fixture.answer);
      await page.route("**/*", route => {
        const request = route.request();
        const url = new URL(request.url());
        if (url.origin !== origin) return route.abort();
        if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role: "admin", username: "sample-account" } });
        if (url.pathname.startsWith("/api/admin/") && host === "web") {
          assert.equal(request.method(), "POST");
          assert.equal(request.headers().origin, origin);
          assert.equal(request.headers().authorization, "Bearer sample-session");
          const { status, body } = fixture.answer({ type: url.pathname.slice("/api/".length), ...request.postDataJSON() });
          return route.fulfill({ status, json: body });
        }
        if (/^\/(api|ragon)\//.test(url.pathname)) return route.abort();
        return route.continue();
      });
      await page.addInitScript(host => {
        window.ragonWindowType = host;
        localStorage.setItem("ragon.account.token", "sample-session");
        localStorage.setItem("ragon.prefs", JSON.stringify({ welcomed: true }));
        window.electronBridge = { async sendMessageFromView(message) {
          if (message.type === "prefs/read") return { welcomed: true };
          if (message.type === "account/state") return { reachable: true, accounts: true,
            signedIn: true, user: "sample-account", role: "admin", local: false,
            apiKey: sessionStorage.getItem("sample-api-key") === "true", lang: "en", text: {} };
          if (host === "electron" && message.type.startsWith("admin/")) return window.answerAdmin(message);
          if (message.type === "work/start") return { started: true, served_model: null };
          if (message.type === "work/send") {
            const { id } = message.message;
            if (id !== undefined) window.postMessage({ channel: "work://message", payload: { id, result: { data: [] } } });
          }
        } };
      }, host);
      await page.goto(origin);
      await page.getByRole("button", { name: "Admin", exact: true }).click();
      await page.getByRole("heading", { name: "Dashboard on Primary" }).waitFor();
      const target = page.getByLabel("Target node");
      await target.selectOption(MEMBER);
      await page.getByRole("heading", { name: "Dashboard on Member" }).waitFor();
      assert.equal(await page.locator(".admin-preview").count(), 0);

      const menu = page.getByRole("navigation", { name: "Areas" });
      await menu.getByRole("button", { name: "Energy", exact: true }).click();
      await page.getByRole("heading", { name: "Energy on Member" }).waitFor();
      const quietFrom = page.getByLabel("From (HH:MM)");
      await page.getByRole("button", { name: "Save quiet hours" }).click({ trial: true });
      assert.equal(await quietFrom.inputValue(), "21:00");
      await quietFrom.fill("22:00");
      await page.getByRole("button", { name: "Save quiet hours" }).click();
      await page.getByRole("status").filter({ hasText: "Quiet hours saved." }).waitFor();

      await menu.getByRole("button", { name: "Labs", exact: true }).click();
      const toggle = page.getByRole("checkbox", { name: /sample_switch/ });
      await page.getByRole("heading", { name: "Labs on Member" }).waitFor();
      await toggle.waitFor();
      assert.equal(await toggle.isChecked(), false);
      await toggle.click();
      await page.getByRole("status").filter({ hasText: /^On$/ }).waitFor();
      await target.selectOption(PRIMARY);
      await page.getByRole("heading", { name: "Labs on Primary" }).waitFor();
      await toggle.waitFor();
      assert.equal(await toggle.isChecked(), false);
      await target.selectOption(MEMBER);
      await page.getByRole("heading", { name: "Labs on Member" }).waitFor();
      await toggle.waitFor();
      assert.equal(await toggle.isChecked(), true);
      await menu.getByRole("button", { name: "Server", exact: true }).click();
      await page.getByRole("heading", { name: "Model Server", exact: true }).waitFor();
      await page.getByText("member-holder", { exact: true }).waitFor();
      await page.getByText("256 of 1,024 pages free", { exact: true }).waitFor();
      await page.getByText("Server ran out of memory", { exact: true }).waitFor();
      for (const label of ["Start server", "Stop server", "Restart server"]) {
        assert.equal(await page.getByRole("button", { name: label, exact: true }).isEnabled(), false);
      }
      await target.selectOption(PRIMARY);
      await page.getByText("primary-holder", { exact: true }).waitFor();
      await page.getByText(/Server restarted/).waitFor();
      assert.equal(await page.getByText("member-holder", { exact: true }).count(), 0);
      assert.equal(await page.getByText("never-render-request-content").count(), 0);

      const button = name => page.getByRole("button", { name, exact: true });
      const backupPicker = page.locator('select[name="backup"]');
      const destinationPicker = page.locator('select[name="destination"]');
      await button("Backups").click();
      await page.getByRole("heading", { name: "Backups on Primary" }).waitFor();
      await page.getByText(/Every day · 02:30 UTC/).waitFor();
      await page.getByText(/Primary backup saved/).waitFor();
      await destinationPicker.selectOption("primary-share");
      await backupPicker.selectOption(PRIMARY_BACKUP);

      await target.selectOption(MEMBER);
      await page.getByRole("heading", { name: "Backups on Member" }).waitFor();
      await page.getByText(/Every week · 04:15 UTC/).waitFor();
      await page.getByText(/Member backup saved/).waitFor();
      await destinationPicker.selectOption("member-share");
      await backupPicker.selectOption(MEMBER_BACKUP);
      assert.equal(await destinationPicker.getByRole("option", { name: "primary-share", exact: true }).count(), 0);
      assert.equal(await backupPicker.locator(`option[value="${PRIMARY_BACKUP}"]`).count(), 0);

      await page.getByLabel("At (UTC)").fill("05:45");
      await button("Save schedule").click();
      await page.getByText(/Every week · 05:45 UTC/).waitFor();
      await button("Back up now").click();
      await page.getByText("Job started.", { exact: true }).waitFor();
      const dialog = page.getByRole("dialog");
      const password = dialog.getByLabel("Enter a sample password");
      await destinationPicker.selectOption("member-share");
      await page.getByLabel("Backup passphrase", { exact: true }).fill("sample-backup-passphrase");
      await page.getByLabel("Backup passphrase again").fill("sample-backup-passphrase");
      await button("Set destination").click();
      await dialog.getByText("Member will write its backups to member-share, encrypted with a key from the passphrase you typed.").waitFor();
      const setDestination = dialog.getByRole("button", { name: "Set destination on Member" });
      assert.equal(await setDestination.isEnabled(), false);
      assert.ok(!fixture.calls.some(call => call.action === "backup.destination"));
      await password.fill("sample-backup-admin-proof");
      await setDestination.click();
      await page.getByText("The action could not be completed.", { exact: true }).waitFor();

      await backupPicker.selectOption(MEMBER_BACKUP);
      await button("Restore…").click();
      await dialog.getByText(`Member will replace its accounts and settings with those in ${MEMBER_BACKUP}.`).waitFor();
      const restore = dialog.getByRole("button", { name: "Restore… on Member" });
      assert.equal(await restore.isEnabled(), false);
      assert.ok(!fixture.calls.some(call => call.action === "backup.restore"));
      await password.fill("sample-backup-admin-proof");
      await restore.click();
      await page.getByText("Job started.", { exact: true }).waitFor();
      assert.equal(await page.getByText("Key sample-member-fingerprint", { exact: true }).count(), 1);
      assert.equal(await page.getByText(/never-render-backup|sample-backup-(passphrase|admin-proof)/).count(), 0);
      assert.equal(await page.getByText("Shown once", { exact: true }).count(), 0);

      const addressed = fixture.calls.filter(call => call.node);
      for (const action of ["status", "server.logs", "backup.status", "backup.destinations"]) {
        assert.deepEqual(new Set(addressed.filter(call => call.action === action).map(call => call.node)), new Set([MEMBER, PRIMARY]));
      }
      assert.ok(addressed.every(call => !["server.start", "server.stop", "server.restart"].includes(call.action)));
      assert.deepEqual(new Set(addressed.filter(call => call.action === "energy.show").map(call => call.node)), new Set([MEMBER]));
      assert.deepEqual(addressed.filter(call => call.action === "quiet-hours.set").map(call => call.node), [MEMBER]);
      assert.equal(addressed.find(call => call.type === "admin/pick").node, MEMBER);
      assert.deepEqual(addressed.filter(call => call.action === "labs.set").map(call => call.node), [MEMBER]);
      assert.ok(addressed.some(call => call.action === "labs.list" && call.node === PRIMARY));
      assert.deepEqual(addressed.filter(call => call.type === "admin/stepUp").map(call => call.action), ["backup.destination", "backup.restore"]);
      for (const action of ["backup.destination", "backup.restore"]) {
        const run = addressed.filter(call => call.type === "admin/run" && call.action === action);
        assert.equal(run.length, 1);
        assert.ok(run[0].stepUp.startsWith(`sample-step-up:${action}:`));
      }
      assert.ok(addressed.filter(call => call.action === "labs.list" && call.node === MEMBER).length >= 2);
      const sessionCalls = fixture.calls.length;
      await page.evaluate(() => {
        sessionStorage.setItem("sample-api-key", "true");
        localStorage.setItem("ragon.account.token", "sk-ragon-sample-e2e-key");
        window.dispatchEvent(new Event("storage"));
      });
      await button("Admin").waitFor({ state: "hidden" });
      await page.getByRole("heading", { name: "Backups on Member" }).waitFor({ state: "hidden" });
      assert.equal(fixture.calls.length, sessionCalls);
    } finally {
      await page.close();
    }
  });
}
