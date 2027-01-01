// Run with node --test src/admin/hosts.e2e.mjs from desktop/ui, with both UI and
// Electron development dependencies installed. Only the renderer runs.
import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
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

const policy = createRequire(import.meta.url)("../../../../ragon-rs/web/policy.json");

// A read's inputs arrive as text; the node types them by the policy's input kinds.
function queryInputs(action, query) {
  const inputs = {};
  for (const [name, raw] of query) {
    let kind = String(policy.adminActions.actions[action].inputs[name]).replace(/\?$/, "");
    const list = kind.startsWith("list:");
    if (list) kind = kind.slice("list:".length);
    const value = kind === "bool" ? raw === "true" : kind === "port" || kind.startsWith("int:") ? Number(raw) : raw;
    if (list) (inputs[name] ??= []).push(value);
    else inputs[name] = value;
  }
  return inputs;
}

// The web page calls /api/admin/v1 where the node serves it. The fixtures speak the page's own
// messages, so a v1 request is read back into one and its answer put into v1's shape.
// The v1 rules of rest.rs and mod.rs that the page has to satisfy (ragon-rs/web/src/admin).
const OWN_NODE = ["diag.bundle", "energy.show", "backup.destinations", "services.restart",
  "storage.clean", "storage.usage", "quiet-hours.set"];
const ACCOUNTS = /^node\.(user|group)\./;
const refused = (status, code) => ({ status, body: { error: { code, message: "refused", requestId: "0" } } });
// Every refusal but a 404 is rewritten to a code, a message and a request id.
const wrapped = answer => answer.status < 300 || answer.status === 404 ? answer
  : refused(answer.status, answer.status === 428 ? "step_up_required" : "unavailable");
// rest.rs command(): a refused command is a 4xx or 5xx, a job is a 202, and a success body is
// rebuilt for the route's schema. Only declared properties are sent (admin-rest-types.json).
function projected(route, answer) {
  if (answer.status !== 200 && answer.status !== 202) return answer;
  const { ok, job, result } = answer.body;
  if (ok === false && result?.greyed) {
    return { status: 503, body: { error: { code: "command_refused", message: result.reason, requestId: "0" } } };
  }
  if (ok === false) return refused(400, "command_refused");
  if (job) {
    const now = "2026-01-01T00:00:00Z";
    return { status: 202, body: { id: job, node: "", action: "", state: "queued", cancellable: true,
      submittedAt: now, startedAt: null, endedAt: null, result: null, error: null, children: [] } };
  }
  const summary = result?.summary ?? "";
  if (route.answers === "outcome") {
    return { status: 200, body: { summary, changed: true, ...(result?.once && { once: result.once }) } };
  }
  assert.equal(route.answers, "operation", "a lossy route was called over v1");
  return { status: 200, body: { summary, items: [] } };
}
const primaryOf = fixture => fixture.answer({ type: "admin/nodes" }).body.primary;

async function answerWeb(fixture, request) {
  const url = new URL(request.url());
  const headers = request.headers();
  if (!url.pathname.startsWith("/api/admin/v1/")) {
    const message = request.method() === "GET" ? Object.fromEntries(url.searchParams) : request.postDataJSON();
    if (url.pathname === "/api/admin/run" && message.action === "admin.key.mint"
      && Object.hasOwn(message.inputs ?? {}, "scope")) return refused(400, "invalid_key_scope");
    return fixture.answer({ type: url.pathname.slice("/api/".length), ...message });
  }
  const path = url.pathname.slice("/api/admin/v1".length);
  const body = request.method() === "GET" ? {} : request.postDataJSON();
  if (path === "/session/step-ups") return wrapped(fixture.answer({ type: "admin/stepUp", ...body }));
  const picked = /^\/nodes\/([^/]+)\/choices\/([^/]+)$/.exec(path);
  if (picked) {
    const [node, list] = [picked[1], picked[2]].map(decodeURIComponent);
    if (ACCOUNTS.test(list) && node !== primaryOf(fixture)) return refused(403, "policy_refused");
    const answer = fixture.answer({ type: "admin/pick", node, list });
    if (answer.status !== 200) return wrapped(answer);
    const items = [...answer.body.items].sort().map(id => ({ id, label: id }));
    return { status: 200, body: { items, nextPageToken: null } };
  }
  // The Jobs dialog polls one job after its test has finished; the fixture knows no such job, and an
  // assertion thrown here would surface after the test ended (Node 22 fails the whole file for it).
  if (request.method() === "GET" && /^\/nodes\/[^/]+\/operations(\/[^/]+)?$/.test(path)) return refused(404, "not_found");
  // The fixture's primary has pairing off (tracker #369): no such page, and Nodes shows no queue.
  if (request.method() === "GET" && /^\/nodes\/[^/]+\/pairing-requests$/.test(path)) return refused(404, "unknown_url");
  const { ADMIN_ROUTES } = await server.ssrLoadModule("/src/admin/generated/routes.ts");
  const node = decodeURIComponent(path.split("/")[2]);
  const [action, route] = Object.entries(ADMIN_ROUTES).find(([, found]) => found.binding === "catalogue"
    && found.method === request.method() && found.path.replace("{nodeId}", encodeURIComponent(node)) === path) ?? [];
  assert.ok(action, `no v1 route for ${request.method()} ${path}`);
  const { confirm, confirmPhrase, ...inputs } = request.method() === "GET" ? queryInputs(action, url.searchParams) : body;
  if (ACCOUNTS.test(action) && node !== primaryOf(fixture)) return refused(403, "policy_refused");
  if (OWN_NODE.includes(action) && inputs.node !== node) return refused(400, "invalid_request");
  const destructive = route.destructive || route.danger || route.dangerWhen?.some(rule =>
    rule.present ? inputs[rule.field] !== undefined && inputs[rule.field] !== false : inputs[rule.field] === rule.equals);
  if (destructive && !confirm) return refused(428, "confirmation_required");
  if (confirm && (confirm.action !== action || confirm.nodeId !== node
    || confirm.target !== (inputs[route.targetField] ?? node))) return refused(400, "invalid_confirmation");
  const stepUp = headers["admin-step-up"];
  return projected(route, wrapped(fixture.answer({ type: "admin/run", action, node, inputs,
    nonce: headers["idempotency-key"] ?? "00000000-0000-4000-8000-000000000000", ...(stepUp && { stepUp }) })));
}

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
      await page.route("**/*", async route => {
        const url = new URL(route.request().url());
        if (url.origin !== origin) return route.abort();
        if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role, username: "sample-account" } });
        if (url.pathname === "/ragon/v1/info") return route.fulfill({ json: { accounts: false } });
        if (url.pathname === "/ragon/v1/setup") return route.fulfill({ json: { accounts: false, local } });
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
      const link = name => page.getByRole("link", { name, exact: true });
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
      await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
      await page.evaluate(() => { document.documentElement.dir = "rtl"; });
      const menu = await page.locator(".admin-shell aside").boundingBox();
      const content = await page.locator(".admin-shell main").boundingBox();
      assert.ok(menu.x > content.x);
      await page.getByLabel("Target node").selectOption("member");
      await link("Accounts").click();
      await page.getByText("Account management requires an account-enabled primary.").waitFor();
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
      // The Areas drawer: the search keeps only the matching links (3606); Escape closes it (3609).
      await button("Areas").click();
      const areasDrawer = page.getByRole("dialog", { name: "Areas" });
      const areaLinks = () => areasDrawer.getByRole("link").allTextContents();
      const everyArea = await areaLinks();
      const search = areasDrawer.getByLabel("Search areas");
      const noMatch = areasDrawer.getByText("No matching areas.");
      await search.fill("jobs");
      assert.deepEqual(await areaLinks(), ["Jobs"]);
      assert.equal(await noMatch.count(), 0);
      await search.fill("no such area");
      assert.deepEqual(await areaLinks(), []);
      await noMatch.waitFor();
      await search.fill("");
      assert.deepEqual(await areaLinks(), everyArea);
      await search.fill("jobs");
      await search.press("Escape");
      await areasDrawer.waitFor({ state: "detached" });
      assert.equal(await page.evaluate(() => document.activeElement?.getAttribute("data-admin-control")), "areas-open");
      // Opened again, the search is empty.
      await button("Areas").click();
      assert.deepEqual(await areaLinks(), everyArea);
      await link("Server").click();
      await page.getByLabel("Server port").fill("9000");
      await button("Stop server").locator("xpath=ancestor::section").getByText("Show command").click();
      await page.getByText("ragon-admin server stop --port 9000").waitFor();
      await button("Stop server").click();
      await dialog.getByText("Stop the model server on port 9000 on Primary. Running sessions will end.").waitFor();
      await dialog.getByText("Your connection to Primary will drop. The page reconnects when it is back.").waitFor();
      const box = await dialog.boundingBox();
      assert.equal(Math.round(box.width), 390);
      assert.equal(Math.round(box.height), 800);
      await dialog.getByRole("button", { name: "Stop server on Primary" }).click();
      await dialog.getByText("Stopping the sample server.").waitFor();
      await button("Cancel job").click();
      await dialog.getByRole("button", { name: "Close", exact: true }).click();
      await button("Areas").click();
      await link("Jobs").click();
      await page.getByRole("row", { name: /Stop server\s+Primary\s+Cancelled/ }).waitFor();
      await page.getByLabel("Target node").selectOption("member");
      await button("Areas").click();
      await link("Server").click();
      await page.getByText("sample-member", { exact: true }).waitFor();
      // The web server refuses `server.start` (tracker #1164): the page shows what to type on the node, and no button.
      await page.getByText(/^ragon-admin server start( --port \d+)?$/).waitFor();
      await page.getByText(/^ragon-admin server stop( --port \d+)? && ragon-admin server start( --port \d+)?$/).waitFor();
      assert.equal(await page.getByText("The web server cannot do this. Type the command in a terminal on Member.").count(), 2);
      for (const verb of ["Start", "Restart"]) assert.equal(await button(`${verb} server`).count(), 0);
      assert.equal(await dialog.count(), 0);
      await button("Areas").click();
      await link("Jobs").click();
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
      await link("Accounts").click();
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
      await page.route("**/*", async route => {
        const request = route.request();
        const url = new URL(request.url());
        if (url.origin !== origin) return route.abort();
        if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role: "admin", username: "sample-account" } });
        if (url.pathname.startsWith("/api/admin/") && host === "web") {
          // A same-origin read carries no Origin of its own.
          if (request.method() !== "GET") assert.equal(request.headers().origin, origin);
          assert.equal(request.headers().authorization, "Bearer sample-session");
          const { status, body } = await answerWeb(fixture, request);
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
      await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
      const target = page.getByLabel("Target node");
      await target.selectOption(MEMBER);
      await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
      assert.equal(await page.locator(".admin-preview").count(), 0);

      const menu = page.getByRole("navigation", { name: "Areas" });
      await menu.getByRole("link", { name: "Energy", exact: true }).click();
      await page.getByRole("heading", { name: "Energy on Member" }).waitFor();
      const quietFrom = page.getByLabel("From (HH:MM)");
      await page.getByRole("button", { name: "Save quiet hours" }).click({ trial: true });
      assert.equal(await quietFrom.inputValue(), "21:00");
      await quietFrom.fill("22:00");
      await page.getByRole("button", { name: "Save quiet hours" }).click();
      await page.getByRole("status").filter({ hasText: "Quiet hours saved." }).waitFor();

      await menu.getByRole("link", { name: "Labs", exact: true }).click();
      const toggle = page.getByRole("checkbox", { name: /sample_switch/ });
      await page.getByRole("heading", { name: "Labs on Member" }).waitFor();
      await toggle.waitFor();
      assert.equal(await toggle.isChecked(), false);
      await toggle.click();
      await page.getByRole("status").filter({ hasText: /^Saved: On\.$/ }).waitFor();
      await target.selectOption(PRIMARY);
      await page.getByRole("heading", { name: "Labs on Primary" }).waitFor();
      await toggle.waitFor();
      assert.equal(await toggle.isChecked(), false);
      await target.selectOption(MEMBER);
      await page.getByRole("heading", { name: "Labs on Member" }).waitFor();
      await toggle.waitFor();
      assert.equal(await toggle.isChecked(), true);
      await menu.getByRole("link", { name: "Server", exact: true }).click();
      await page.getByRole("heading", { name: "Model Server", exact: true }).waitFor();
      await page.getByText("member-holder", { exact: true }).waitFor();
      await page.getByText("256 of 1,024 pages free", { exact: true }).waitFor();
      await page.getByText("Server ran out of memory", { exact: true }).waitFor();
      assert.equal(await page.getByRole("button", { name: "Stop server", exact: true }).isEnabled(), true);
      // The web server refuses `server.start` (tracker #1164): the page shows what to type on the node instead.
      for (const label of ["Start server", "Restart server"]) {
        assert.equal(await page.getByRole("button", { name: label, exact: true }).count(), 0);
        await page.getByRole("button", { name: `Copy ${label}`, exact: true }).waitFor();
      }
      await page.getByText("ragon-admin server start --port 8001", { exact: true }).waitFor();
      await target.selectOption(PRIMARY);
      await page.getByText("primary-holder", { exact: true }).waitFor();
      await page.getByText(/Server restarted/).waitFor();
      assert.equal(await page.getByText("member-holder", { exact: true }).count(), 0);
      assert.equal(await page.getByText("never-render-request-content").count(), 0);

      const button = name => page.getByRole("button", { name, exact: true });

      const link = name => page.getByRole("link", { name, exact: true });
      const backupPicker = page.locator('select[name="backup"]');
      const destinationPicker = page.locator('select[name="destination"]');
      await link("Backups").click();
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
      await button("Back up this node").click();
      await page.getByText("Job started.", { exact: true }).waitFor();
      const dialog = page.getByRole("dialog");
      const password = dialog.getByLabel("Your account password");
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

const ANA_KEY_SELECTOR = `${"a".repeat(32)}:${"b".repeat(32)}`;
const PLANTED_RAW_KEY = `sk-ragon-${"z".repeat(43)}`;
const PLANTED_KEY_HASH = "e".repeat(64);

// Account messages name the primary, the only node v1 takes them on.
function syntheticAccountsAdmin() {
  let keys = [{ selector: ANA_KEY_SELECTOR, username: "ana", name: `workstation-${PLANTED_RAW_KEY}`, lastUse: 1_764_583_200 }];
  let keysUnavailable = false;
  let failNextList = false;
  let removed = [{ selector: "kept-person", name: "kept-person", removed: 1_764_500_000, keptUntil: 1_767_092_000, hasChat: false }];
  const groups = new Map([["ops", { name: "ops", members: ["ana"], sessions: 4, tokensPerDay: 50000 }]]);
  const calls = [];
  const answer = message => {
    calls.push(message);
    const ok = body => ({ status: 200, body });
    switch (message.type) {
      case "admin/nodes":
        return ok({ primary: PRIMARY, nodes: [{ id: MEMBER, name: "Member", state: "offline" }, { id: PRIMARY, name: "Primary", state: "online" }] });
      case "admin/catalogue":
        return ok({ actions: {
          "node.user.list": { risk: "read" },
          "node.user.invites": { risk: "read" },
          "node.user.channels": { risk: "read" },
          "node.group.list": { risk: "read" },
          "node.user.invite": { risk: "change" },
          "node.user.invite-revoke": { risk: "change" },
          "node.user.reset": { risk: "danger" },
          "node.user.remove": { risk: "danger" },
          "node.user.restore": { risk: "risky" },
          "node.user.purge": { risk: "danger" },
          "node.user.stop": { risk: "risky" },
          "node.user.limits": { risk: "change" },
          "node.group.set": { risk: "change" },
          "node.group.remove": { risk: "risky" },
          "node.user.promote": { risk: "danger" },
          "node.user.demote": { risk: "danger" },
        } });
      case "admin/pick": {
        assert.ok([MEMBER, PRIMARY].includes(message.node));
        if (message.list === "node.user.keys") {
          if (keysUnavailable) return { status: 503, body: { error: "Unavailable" } };
          return ok({ items: keys.map(k => k.selector) });
        }
        if (message.list === "node.user.list") return ok({ items: ["ana", "solo"] });
        if (message.list === "node.user.removed") return ok({ items: removed.map(r => r.selector) });
        if (message.list === "node.group.list") return ok({ items: [...groups.keys()] });
        if (message.list === "node.user.channels") return ok({ items: ["0123456789abcdef"] });
        if (message.list === "node.user.devices") return ok({ items: ["laptop"] });
        if (message.list === "node.user.sessions") return ok({ items: ["7"] });
        if (message.list === "node.user.invites") return ok({ items: ["inv-open-1"] });
        throw new Error(`Unexpected picker ${message.list}`);
      }
      case "admin/stepUp":
        assert.equal(message.node, PRIMARY);
        assert.ok(["node.user.invite", "node.user.reset", "node.user.stop", "node.user.purge"].includes(message.action));
        // A wrong password is refused before anything runs, as the primary's step-up does.
        if (message.password === "sample-locked-proof") return { status: 429, body: { error: "Too many wrong passwords: try again in ten minutes." } };
        if (message.password !== "sample-accounts-proof") return { status: 403, body: { error: "The password was not accepted." } };
        return ok({ token: `accounts-step-up:${message.node}:${message.action}:${message.inputsHash}` });
      case "admin/run": {
        assert.match(message.nonce, /^[a-f0-9-]{36}$/);
        if (message.action === "node.user.list") {
          assert.deepEqual(message.inputs, { sessions: true });
          if (failNextList) {
            failNextList = false;
            return { status: 500, body: { ok: false, error: "Transient primary read failure" } };
          }
          return ok({ ok: true, risk: "read", result: { ok: true, fields: {
            users: [
              {
                username: "ana", role: "user", service: false, created: 1_764_000_000, lastUse: 1_764_583_200,
                group: "ops", limits: { sessions: null, tokensPerDay: null }, effectiveLimits: { sessions: 4, tokensPerDay: 50000 },
                devices: ["laptop"], sessions: [{ id: "7", client: "ragon-web", device: "laptop", lastUse: 1_764_583_200 }],
                channels: [{ id: "0123456789abcdef", kind: "signal", chatIdentity: "+15550009999" }],
              },
              {
                username: "solo", role: "user", service: false, created: 1_764_000_100, lastUse: null,
                group: null, limits: { sessions: null, tokensPerDay: null }, effectiveLimits: { sessions: 8, tokensPerDay: 100000 },
                devices: [], sessions: [], channels: [],
              },
            ],
            removed,
            keys: keysUnavailable ? null : keys,
            keysUnavailable,
            fleetLimits: { sessions: 8, tokensPerDay: 100000 },
            plantedHash: PLANTED_KEY_HASH,
          } } });
        }
        if (message.action === "node.user.invites") {
          return ok({ ok: true, risk: "read", result: { ok: true, fields: {
            invites: [{ id: "inv-open-1", role: "user", group: "ops", note: null, issuedBy: "sample-account", expires: 1_765_000_000 }],
          } } });
        }
        if (message.action === "node.group.list") {
          return ok({ ok: true, risk: "read", result: { ok: true, fields: {
            groups: [...groups.values()],
            fleet: { sessions: 8, tokensPerDay: 100000 },
          } } });
        }
        const hash = createHash("sha256").update(JSON.stringify(message.inputs)).digest("hex");
        const expectedStep = `accounts-step-up:${message.node}:${message.action}:${hash}`;
        if (message.action === "node.user.invite") {
          assert.equal(message.node, PRIMARY);
          assert.equal(message.stepUp, expectedStep);
          return ok({ ok: true, risk: "danger", result: {
            ok: true, summary: "Invite created (admin). Copy it before closing.",
            once: {
              link: "https://primary.local/invite#token=once-admin-invite",
              code: "WXYZ-6789",
              qr: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="#fff"/></svg>',
            },
          } });
        }
        if (message.action === "node.user.reset") {
          assert.equal(message.node, PRIMARY);
          assert.equal(message.stepUp, expectedStep);
          if (message.inputs.channel) {
            return ok({ ok: true, risk: "danger", result: {
              ok: true, summary: "Reset link sent to signal. It is never shown here.",
              once: { link: "https://primary.local/invite#token=must-never-show" },
            } });
          }
          return ok({ ok: true, risk: "danger", result: {
            ok: true, summary: "Give this link to solo only; using it yourself is recorded.",
            once: { link: "https://primary.local/invite#token=once-handover-reset" },
          } });
        }
        if (message.action === "node.group.set") {
          assert.equal(message.node, PRIMARY);
          const { group: name, ...changes } = message.inputs;
          groups.set(name, { members: [], sessions: null, tokensPerDay: null, ...groups.get(name), ...changes, name });
          return ok({ ok: true, risk: "change", result: { ok: true, summary: `Group ${message.inputs.group} saved.` } });
        }
        if (message.action === "node.user.limits") {
          assert.equal(message.node, PRIMARY);
          return ok({ ok: true, risk: "change", result: { ok: true, summary: "Limits updated for ana." } });
        }
        if (message.action === "node.user.stop") {
          assert.equal(message.node, PRIMARY);
          assert.deepEqual(message.inputs, { key: ANA_KEY_SELECTOR, name: "ana" });
          if (message.stepUp !== expectedStep) {
            return { status: 428, body: { stepUp: "required", risk: "risky" } };
          }
          keys = [];
          return ok({ ok: true, risk: "risky", result: {
            ok: true, summary: "API key workstation-[redacted] of ana revoked.",
            fields: { name: "workstation-[redacted]", last_use: 1_764_583_200 },
            once: { key: PLANTED_RAW_KEY },
          } });
        }
        if (message.action === "node.user.purge") {
          assert.equal(message.node, PRIMARY);
          assert.equal(message.stepUp, expectedStep);
          assert.deepEqual(message.inputs, { name: "kept-person" });
          removed = [];
          return ok({ ok: true, risk: "danger", result: { ok: true, summary: "kept-person and their data are removed." } });
        }
        throw new Error(`Unexpected action ${message.action}`);
      }
      default:
        throw new Error("Unexpected Admin message");
    }
  };
  return {
    answer,
    calls,
    setKeysUnavailable: flag => { keysUnavailable = flag; },
    failNextRefresh: () => { failNextList = true; },
  };
}

for (const host of ["web", "electron"]) {
  test(`T15 primary-authoritative Accounts and A53 keys in the ${host} renderer`, async () => {
    const page = await browser.newPage({ bypassCSP: true });
    const origin = new URL(server.resolvedUrls.local[0]).origin;
    const fixture = syntheticAccountsAdmin();
    const consoleLines = [];
    page.on("console", message => consoleLines.push(message.text()));
    page.setDefaultTimeout(25000);
    try {
      await page.exposeFunction("answerAccountsAdmin", fixture.answer);
      await page.route("**/*", async route => {
        const request = route.request();
        const url = new URL(request.url());
        if (url.origin !== origin) return route.abort();
        if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role: "admin", username: "sample-account" } });
        if (url.pathname.startsWith("/api/admin/") && host === "web") {
          // A same-origin read carries no Origin of its own.
          if (request.method() !== "GET") assert.equal(request.headers().origin, origin);
          assert.equal(request.headers().authorization, "Bearer sample-session");
          const { status, body } = await answerWeb(fixture, request);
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
            apiKey: false, lang: "en", text: {} };
          if (host === "electron" && message.type.startsWith("admin/")) return window.answerAccountsAdmin(message);
          if (message.type === "work/start") return { started: true, served_model: null };
          if (message.type === "work/send") {
            const { id } = message.message;
            if (id !== undefined) window.postMessage({ channel: "work://message", payload: { id, result: { data: [] } } });
          }
        } };
      }, host);
      await page.goto(origin);
      const button = name => page.getByRole("button", { name, exact: true });
      const link = name => page.getByRole("link", { name, exact: true });
      await button("Admin").click();
      const target = page.getByLabel("Target node");
      await target.selectOption(MEMBER);
      await page.getByRole("navigation", { name: "Areas" }).getByRole("link", { name: "Accounts", exact: true }).click();
      await page.getByRole("heading", { name: "Accounts on Member" }).waitFor();
      await page.getByText("Accounts run on the primary node (Primary) whatever node is selected.").waitFor();
      await page.getByText("Fleet default limits: 8 sessions at once · 100000 tokens per UTC day.").waitFor();

      const dialog = page.getByRole("dialog");
      const password = dialog.getByLabel("Your account password");

      // Admin invite sits above the people table, explains the two roles, shows link + code + QR once, then clears them on Close.
      await page.getByText("Permitted roles: user (uses Ask and Work within fleet or group limits; no Admin access) and admin (full fleet administration).").waitFor();
      await page.getByLabel("Invite role").selectOption("admin");
      await button("Create invite").click();
      await password.fill("sample-accounts-proof");
      await dialog.getByRole("button", { name: "Create invite on Member" }).click();
      await dialog.getByAltText("Invite QR code").waitFor();
      await dialog.getByText("https://primary.local/invite#token=once-admin-invite").waitFor();
      await dialog.getByText("WXYZ-6789").waitFor();
      await button("Close").click();
      assert.equal(await page.getByText(/once-admin-invite|WXYZ-6789/).count(), 0);

      // Selecting a person in the people table opens their details (bound-chat reset, limits, keys).
      await page.getByRole("button", { name: "Details for ana" }).click();
      await page.getByText("workstation-[redacted]").locator("visible=true").first().waitFor();
      await page.getByLabel("Bound chat").selectOption("0123456789abcdef");
      await button("Send reset link").click();
      // Signing every device out is confirmed first: the consequence names the person and every device.
      await dialog.getByText("Start a password reset for ana on Member's primary accounts store and sign out every device.").waitFor();
      await password.fill("sample-accounts-proof");
      await dialog.getByRole("button", { name: "Send reset link on Member" }).click();
      await page.getByText("Reset link sent to signal. It is never shown here.").waitFor();
      assert.equal(await page.getByText(/must-never-show/).count(), 0);

      await page.getByLabel("Max sessions at once (0–64, empty for default)").fill("2");
      await button("Save user limits").click();
      await page.getByText("Limits updated for ana.").waitFor();

      // Risky key revoke on Member handles overlay 428 step-up, binds exact selector, and removes key.
      await page.getByRole("button", { name: "Revoke key workstation-[redacted] (ana)" }).click();
      await dialog.getByRole("button", { name: "Revoke key on Member" }).click();
      await dialog.getByText("This action needs your password again.").waitFor();
      await password.fill("sample-accounts-proof");
      await dialog.getByRole("button", { name: "Revoke key on Member" }).click();
      await page.getByText("No live regular API keys.").waitFor();

      // Selecting solo shows unbound hand-over reset warning + once link, even when post-action refresh fails!
      await page.getByRole("button", { name: "Details for solo" }).click();
      await page.getByText("Give this link to solo only; using it yourself is recorded").waitFor();
      fixture.failNextRefresh();
      await button("Issue hand-over link").click();
      await password.fill("sample-accounts-proof");
      await dialog.getByRole("button", { name: "Send reset link on Member" }).click();
      await dialog.getByText("https://primary.local/invite#token=once-handover-reset").waitFor();
      await page.getByText("The change succeeded, but refreshing the accounts list failed.").waitFor();
      await button("Close").click();
      assert.equal(await page.getByText(/once-handover-reset/).count(), 0);

      // Named Groups section saves groups cleanly.
      await page.getByLabel("Group name").fill("research");
      await page.getByRole("group", { name: "Group members" }).getByLabel("ana").check();
      await button("Save group").click();
      await page.getByText("Group research saved.").waitFor();

      // Re-select ana so the person detail view is open for the Delete user dialog check below.
      await page.getByRole("button", { name: "Details for ana" }).click();

      // Restore and permanent deletion are separate controls; Cancel and a wrong password change nothing.
      const changes = () => fixture.calls.filter(m => m.type === "admin/run" && /^node\.user\.(purge|restore|remove)$/.test(m.action)).length;
      const unchanged = changes();
      const removedList = page.getByRole("region", { name: "Removed accounts (30-day keep)" });
      const purgeSection = removedList.getByRole("region", { name: "Delete permanently" });
      await removedList.getByRole("button", { name: "Restore account kept-person" }).waitFor();
      assert.equal(await purgeSection.getByRole("button", { name: /Restore/ }).count(), 0);
      await purgeSection.getByRole("button", { name: "Delete kept-person permanently" }).click();
      await dialog.getByText("Permanently delete kept-person and their kept data now on Member's primary accounts store.").waitFor();
      await dialog.getByText(/^Without this, kept-person can be restored until /).waitFor();
      await dialog.getByText(/^Lost for good: /).waitFor();
      const shape = await dialog.evaluate(element => ({
        focus: document.activeElement === element.querySelector("input") ? "password" : document.activeElement?.textContent,
        described: element.getAttribute("aria-describedby") && document.getElementById(element.getAttribute("aria-describedby"))?.textContent,
        order: [...element.querySelectorAll("p, label, button")].map(item => item.tagName === "P" ? "p" : item.tagName === "LABEL" ? "password" : item.textContent),
        row: [...element.querySelectorAll(".dialog-buttons > button")].map(item => item.textContent),
      }));
      assert.equal(shape.focus, "password");
      assert.match(shape.described, /Permanently delete kept-person.*restored until.*Lost for good/);
      assert.deepEqual(shape.order, ["p", "p", "p", "password", "Cancel", "Delete kept-person permanently"]);
      assert.deepEqual(shape.row, ["Cancel", "Delete kept-person permanently"]);
      assert.equal(await dialog.getByRole("button", { name: "Delete kept-person permanently" }).isEnabled(), false);
      // Typed, then Cancel: no step-up and no change is sent, and the reopened field is empty.
      const exchanges = () => fixture.calls.filter(m => m.type === "admin/stepUp").length;
      const exchanged = exchanges();
      await password.fill("typed-then-cancelled");
      await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
      await dialog.waitFor({ state: "detached" });
      assert.equal(changes(), unchanged);
      assert.equal(exchanges(), exchanged);
      await purgeSection.getByRole("button", { name: "Delete kept-person permanently" }).click();
      assert.equal(await password.inputValue(), "");
      await password.fill("not-the-account-password");
      // While the dialog is open the typed value lives only in the field's live value, never in the page's markup.
      assert.equal((await page.content()).includes("not-the-account-password"), false, "typed password in the open dialog's markup");
      await dialog.getByRole("button", { name: "Delete kept-person permanently" }).click();
      await dialog.getByRole("alert").getByText("Nothing was changed: the password was not accepted. Check it and try again.").waitFor();
      assert.equal(await password.inputValue(), "");
      assert.equal((await page.content()).includes("not-the-account-password"), false, "refused password in the reopened dialog's markup");
      assert.equal(changes(), unchanged);
      // A lockout is not reported as a wrong password, and still runs nothing.
      await password.fill("sample-locked-proof");
      await dialog.getByRole("button", { name: "Delete kept-person permanently" }).click();
      await dialog.getByRole("alert").getByText("Nothing was changed: too many wrong passwords. Try again in ten minutes.").waitFor();
      assert.equal(await password.inputValue(), "");
      assert.equal(changes(), unchanged);
      await removedList.getByText("kept-person", { exact: true }).waitFor();
      await password.fill("sample-accounts-proof");
      await dialog.getByRole("button", { name: "Delete kept-person permanently" }).click();
      await page.getByText("No removed accounts in the 30-day keep.").waitFor();
      assert.equal(changes(), unchanged + 1);

      // Removing a person asks for the password and names the person; Cancel leaves the account.
      await page.getByRole("button", { name: "Delete user ana" }).click();
      await dialog.getByRole("button", { name: "Delete user ana" }).waitFor();
      await password.waitFor();
      await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
      await dialog.waitFor({ state: "detached" });
      assert.equal(changes(), unchanged + 1);

      // Primary selection reflects the same authoritative state and renders unavailable key-store alert when unavailable.
      fixture.setKeysUnavailable(true);
      await target.selectOption(PRIMARY);
      await page.getByRole("heading", { name: "Accounts on Primary" }).waitFor();
      await page.getByText("The primary API key store is unavailable.").waitFor();

      const html = await page.content();
      const typed = ["sample-accounts-proof", "not-the-account-password", "sample-locked-proof", "typed-then-cancelled"];
      for (const secret of [PLANTED_RAW_KEY, PLANTED_KEY_HASH, "+15550009999", ANA_KEY_SELECTOR, ...typed]) {
        assert.equal(html.includes(secret), false, `leaked ${secret}`);
      }
      for (const secret of typed) assert.equal(consoleLines.some(line => line.includes(secret)), false, `logged ${secret}`);
    } finally {
      await page.close();
    }
  });
}

const MAC_MEMBER = "33333333-3333-4333-8333-333333333333";
const PLANTED_FORGE_PW = "forge-owner-secret-pw-8888";
const PLANTED_FORGE_TOKEN = "f".repeat(40);

function syntheticForgeAdmin() {
  let linkMode = "ok";
  const nodeState = new Map([
    [PRIMARY, { enabled: true, running: true, role: "record" }],
    [MEMBER, { enabled: true, running: true, role: "mirror" }],
  ]);
  const calls = [];
  const answer = message => {
    calls.push(message);
    const ok = body => ({ status: 200, body });
    switch (message.type) {
      case "admin/nodes":
        return ok({
          primary: PRIMARY,
          nodes: [
            { id: PRIMARY, name: "Primary", state: "online" },
            { id: MEMBER, name: "Member", state: "online" },
            { id: MAC_MEMBER, name: "MacMember", state: "online" },
          ],
        });
      case "admin/catalogue":
        return ok({
          actions: {
            "forge.status": { risk: "read" },
            "forge.storage": { risk: "read" },
            "forge.on": { risk: "change", long: true },
            "forge.off": { risk: "risky", long: true },
            "forge.password": { risk: "danger", noKey: true },
          },
        });
      case "admin/stepUp":
        assert.equal(message.node, MEMBER);
        assert.equal(message.action, "forge.off");
        assert.equal(message.password, "sample-forge-proof");
        return ok({ token: `forge-step-up:${message.node}:${message.inputsHash}` });
      case "admin/run": {
        assert.match(message.nonce, /^[a-f0-9-]{36}$/);
        if (message.node === MAC_MEMBER) {
          return ok({
            ok: false,
            result: {
              ok: false,
              greyed: true,
              reason: "This action is only supported on Linux (this node runs macOS).",
            },
          });
        }
        const current = nodeState.get(message.node);
        assert.ok(current);
        if (message.action === "forge.status") {
          assert.deepEqual(message.inputs, {});
          const isPrimary = message.node === PRIMARY;
          const ready = current.enabled && current.running && linkMode === "ok";
          const adminUrl = !ready
            ? (linkMode === "spoofed" ? `http://owner:${PLANTED_FORGE_PW}@evil.example/forge/` : null)
            : (isPrimary ? "http://127.0.0.1:3100/forge/" : "http://member.local:3100/forge/");
          const linkRefused = linkMode === "unauthorized"
            ? "unauthorized"
            : (!ready && linkMode !== "spoofed" ? "unavailable" : undefined);
          return ok({
            ok: true,
            risk: "read",
            result: {
              ok: true,
              fields: {
                nodeId: message.node,
                enabled: current.enabled,
                running: current.running,
                role: current.role,
                frozen: false,
                recordName: isPrimary ? null : "Primary",
                repositoriesReadable: current.running,
                repositories: current.running
                  ? [{
                      name: isPrimary ? "owner/ragon" : "owner/ragon-mirror",
                      private: !isPrimary,
                      archived: false,
                      mirror: !isPrimary,
                      token: PLANTED_FORGE_TOKEN,
                    }]
                  : [],
                backup: isPrimary
                  ? {
                      recorded: true,
                      ok: true,
                      at: 1_764_890_000,
                      set: "forge-20261205-063000",
                      sentTo: ["Member"],
                      errorCode: null,
                      latestHeld: null,
                    }
                  : {
                      recorded: false,
                      ok: null,
                      at: null,
                      set: null,
                      sentTo: [],
                      errorCode: null,
                      latestHeld: "forge-20261204-063000",
                    },
                githubMirror: isPrimary
                  ? { enabled: true, at: 1_764_900_000, ok: true, stopped: false, failedCount: 0, heldCount: 1, account: PLANTED_FORGE_PW }
                  : null,
                adminUrl,
                ...(linkRefused ? { linkRefused } : {}),
                ownerPassword: PLANTED_FORGE_PW,
              },
              once: { password: PLANTED_FORGE_PW },
            },
          });
        }
        if (message.action === "forge.storage") {
          assert.deepEqual(message.inputs, {});
          const isPrimary = message.node === PRIMARY;
          return ok({
            ok: true,
            risk: "read",
            result: {
              ok: true,
              fields: {
                usage: isPrimary
                  ? { repositories: 1_300_000_000, logs_artefacts: 120_000_000, dumps: 250_000_000, other: 60_000_000, total: 1_730_000_000 }
                  : { repositories: 410_000_000, logs_artefacts: 15_000_000, dumps: 0, other: 25_000_000, total: 450_000_000 },
                freeGb: isPrimary ? 210.5 : 325.0,
                budgetGb: 10,
                warnings: [`leaked-${PLANTED_FORGE_TOKEN}`],
                backup: isPrimary
                  ? {
                      recorded: true,
                      ok: true,
                      at: 1_764_890_000,
                      set: "forge-20261205-063000",
                      sentTo: ["Member"],
                      errorCode: null,
                      latestHeld: null,
                    }
                  : {
                      recorded: false,
                      ok: null,
                      at: null,
                      set: null,
                      sentTo: [],
                      errorCode: null,
                      latestHeld: "forge-20261204-063000",
                    },
              },
            },
          });
        }
        if (message.action === "forge.off") {
          assert.equal(message.node, MEMBER);
          const hash = createHash("sha256").update(JSON.stringify(message.inputs)).digest("hex");
          if (message.stepUp !== `forge-step-up:${MEMBER}:${hash}`) {
            return { status: 428, body: { stepUp: "required", risk: "risky" } };
          }
          current.enabled = false;
          current.running = false;
          return { status: 202, body: { ok: true, job: "forge-off-job-01" } };
        }
        if (message.action === "forge.on") {
          assert.equal(message.node, MEMBER);
          current.enabled = true;
          current.running = true;
          return { status: 202, body: { ok: true, job: "forge-on-job-02" } };
        }
        throw new Error(`Unexpected Forge action ${message.action}`);
      }
      case "admin/cancel":
        return ok({ ok: true });
      default:
        throw new Error(`Unexpected Admin message ${message.type}`);
    }
  };
  return {
    answer,
    calls,
    setLinkMode(mode) { linkMode = mode; },
  };
}

for (const host of ["web", "electron"]) {
  test(`T15 Forge per-node card, link refusals, and queued jobs in the ${host} renderer`, async () => {
    const page = await browser.newPage({ bypassCSP: true });
    const origin = new URL(server.resolvedUrls.local[0]).origin;
    const fixture = syntheticForgeAdmin();
    const openedUrls = [];
    page.setDefaultTimeout(25000);
    try {
      await page.exposeFunction("answerForgeAdmin", fixture.answer);
      await page.exposeFunction("recordOpenedUrl", url => openedUrls.push(url));
      await page.route("**/*", async route => {
        const request = route.request();
        const url = new URL(request.url());
        if (url.origin !== origin) return route.abort();
        if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role: "admin", username: "ana" } });
        if (url.pathname.startsWith("/api/admin/") && host === "web") {
          const { status, body } = await answerWeb(fixture, request);
          return route.fulfill({ status, json: body });
        }
        if (/^\/(api|ragon)\//.test(url.pathname)) return route.abort();
        return route.continue();
      });
      await page.addInitScript(host => {
        window.ragonWindowType = host;
        localStorage.setItem("ragon.account.token", "sample-session");
        localStorage.setItem("ragon.prefs", JSON.stringify({ welcomed: true }));
        const realOpen = window.open;
        window.open = url => {
          void window.recordOpenedUrl(String(url));
          return null;
        };
        void realOpen;
        window.electronBridge = { async sendMessageFromView(message) {
          if (message.type === "prefs/read") return { welcomed: true };
          if (host === "web" && message.type === "work/start") return { started: true, served_model: null };
          if (message.type === "work/send") {
            const { id } = message.message;
            if (id !== undefined) window.postMessage({ channel: "work://message", payload: { id, result: { data: [] } } });
            return;
          }
          if (message.type === "account/state") {
            return {
              reachable: true, accounts: true, signedIn: true, user: "ana",
              role: "admin", lang: "en", text: {}, local: false, apiKey: false,
            };
          }
          if (host === "electron" && message.type === "open/url") {
            await window.recordOpenedUrl(message.url);
            return message.url;
          }
          if (host === "electron" && message.type.startsWith("admin/")) return window.answerForgeAdmin(message);
          throw new Error(`Unexpected host message ${message.type}`);
        } };
      }, host);

      await page.goto(`${origin}/`);
      const button = name => page.getByRole("button", { name, exact: true });
      const link = name => page.getByRole("link", { name, exact: true });
      const dialog = page.getByRole("dialog");
      const target = page.getByLabel("Target node");
      await button("Admin").click();
      await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
      await link("Forge").click();

      // Primary node shows record state, storage alarm, backup state, and clean primary link.
      await page.getByRole("heading", { name: "Forge on Primary" }).waitFor();
      await page.getByText("Forge of record").waitFor();
      await page.getByText("owner/ragon (shared)").waitFor();
      await page.getByText("1.73 GB (10 GB budget)").waitFor();
      await page.getByText("Repositories use 1.3 GB, above the 1 GB alarm.").waitFor();
      await page.getByText(/Succeeded · forge-20261205-063000/).waitFor();
      const primaryLink = page.getByRole("link", { name: "Open forge administration on Primary" });
      assert.equal(await primaryLink.getAttribute("href"), "http://127.0.0.1:3100/forge/");
      await primaryLink.click();
      assert.deepEqual(openedUrls, ["http://127.0.0.1:3100/forge/"]);

      // Member node shows distinct mirror state, held backup, and distinct member destination.
      await target.selectOption(MEMBER);
      await page.getByRole("heading", { name: "Forge on Member" }).waitFor();
      await page.getByText("Read-only mirror of Primary").waitFor();
      await page.getByText("owner/ragon-mirror (private, mirror)").waitFor();
      await page.getByText("450.0 MB (10 GB budget)").waitFor();
      await page.getByText("Newest backup held here: forge-20261204-063000").waitFor();
      const memberLink = page.getByRole("link", { name: "Open forge administration on Member" });
      assert.equal(await memberLink.getAttribute("href"), "http://member.local:3100/forge/");
      await memberLink.click();
      assert.deepEqual(openedUrls, ["http://127.0.0.1:3100/forge/", "http://member.local:3100/forge/"]);

      // Risky `forge.off` uses confirmation + overlay 428 step-up + opens A19/A4 job drawer; stopped node refuses unavailable link.
      await button("Turn off Forge").click();
      await dialog.getByText("Stop Forge on Member and remove its network advertisement. Repository data stays on disk.").waitFor();
      await dialog.getByRole("button", { name: "Turn off Forge on Member" }).click();
      await dialog.getByText("This action needs your password again.").waitFor();
      await dialog.getByLabel("Your account password").fill("sample-forge-proof");
      await dialog.getByRole("button", { name: "Turn off Forge on Member" }).click();
      await dialog.getByRole("heading", { name: "Turn off Forge on Member" }).waitFor();
      await button("Close").click();
      await page.getByText("Off · Stopped").waitFor();
      await page.getByText("Forge admin pages are unavailable on this node.").waitFor();
      assert.equal(await page.getByRole("link", { name: "Open forge administration on Member" }).count(), 0);

      // `forge.on` starts job and brings Member Forge back online.
      await button("Turn on Forge").click();
      await dialog.getByRole("heading", { name: "Turn on Forge on Member" }).waitFor();
      await button("Close").click();
      await page.getByText("On · Running").waitFor();

      // Unauthorized destination and spoofed credential URL are both refused with no link rendered.
      fixture.setLinkMode("unauthorized");
      await target.selectOption(PRIMARY);
      await page.getByText("This session is not authorized to open Forge admin pages.").waitFor();
      assert.equal(await page.getByRole("link", { name: "Open forge administration on Primary" }).count(), 0);

      fixture.setLinkMode("spoofed");
      await target.selectOption(MEMBER);
      await page.getByText("Forge admin pages are unavailable on this node.").waitFor();
      assert.equal(await page.getByRole("link", { name: "Open forge administration on Member" }).count(), 0);

      // Non-Linux member shows platform refusal and disables lifecycle buttons.
      await target.selectOption(MAC_MEMBER);
      await page.getByText("This action is only supported on Linux (this node runs macOS).").waitFor();
      assert.equal(await button("Turn on Forge").isDisabled(), true);
      assert.equal(await button("Turn off Forge").isDisabled(), true);

      // forge.password control is absent and zero planted credentials appear in the DOM.
      assert.equal(await page.getByText(/forge\.password/i).count(), 0);
      const html = await page.content();
      for (const secret of [PLANTED_FORGE_PW, PLANTED_FORGE_TOKEN, "sample-forge-proof", "evil.example"]) {
        assert.equal(html.includes(secret), false, `leaked ${secret}`);
      }
    } finally {
      await page.close();
    }
  });
}

const UNKNOWN_MEMBER = "44444444-4444-4444-8444-444444444444";

function syntheticDeveloperAdmin({ primaryHasSource = true } = {}) {
  let jobCounter = 0;
  let airgappedPrimary = false;
  const calls = [];
  const jobs = [];
  const answer = message => {
    calls.push(message);
    const ok = body => ({ status: 200, body });
    switch (message.type) {
      case "admin/nodes":
        return ok({
          primary: PRIMARY,
          nodes: [
            { id: PRIMARY, name: "Primary", state: "online" },
            { id: MEMBER, name: "Member", state: "online" },
            { id: UNKNOWN_MEMBER, name: "UnknownMember", state: "online" },
            { id: MAC_MEMBER, name: "MacMember", state: "online" },
          ],
        });
      case "admin/catalogue":
        return ok({
          actions: {
            "dashboard.summary": { risk: "read" },
            "audit.egress": { risk: "read", long: true },
            "codex.build": { risk: "change", long: true, network: true },
            "desktop.build": { risk: "change", long: true, network: true },
            "codex.test": { risk: "change", long: true },
            "swe-bench.status": { risk: "read" },
            "swe-bench.smoke": { risk: "risky", long: true },
            "swe-bench.setup": { risk: "change", long: true, network: true },
            "swe-bench.build-images": { risk: "change", long: true, network: true },
            "swe-bench.run": { risk: "risky", long: true },
            "swe-bench.eval": { risk: "change", long: true },
            "swe-bench.report": { risk: "read" },
            "swe-bench.clean": { risk: "risky", long: true },
            "swe-bench.pin-images": { risk: "risky" },
            "swe-bench.shard": { risk: "change" },
            "swe-bench.merge": { risk: "change" },
          },
        });
      case "admin/pick": {
        if (message.node === MEMBER || message.node === UNKNOWN_MEMBER || (message.node === PRIMARY && !primaryHasSource)) {
          return { status: 403, body: { ok: false, refused: "no_source", error: "This node was installed without the source tree." } };
        }
        if (message.node === MAC_MEMBER) return ok({ items: [] });
        const map = {
          "swe-bench.runs": ["nightly-20261205"],
          "swe-bench.lists": ["verified-slice.txt"],
          "swe-bench.files": ["default", "high-swe"],
          "swe-bench.images": ["astropy-astropy-12907"],
        };
        return ok({ items: map[message.list] ?? [] });
      }
      case "admin/stepUp":
        assert.equal(message.action, "swe-bench.clean");
        assert.equal(message.password, "sample-dev-proof");
        return ok({ token: `dev-step-up:${message.node}:${message.inputsHash}` });
      case "admin/run": {
        assert.match(message.nonce, /^[a-f0-9-]{36}$/);
        if (message.action === "dashboard.summary") {
          if (message.node === UNKNOWN_MEMBER) {
            return ok({ ok: true, risk: "read", result: { ok: true, fields: { nodeId: UNKNOWN_MEMBER, up: true, version: "0.9.9" } } });
          }
          const sources = message.node === PRIMARY
            ? { codex: primaryHasSource, desktop: primaryHasSource }
            : message.node === MAC_MEMBER
              ? { codex: true, desktop: true }
              : { codex: false, desktop: false };
          return ok({
            ok: true,
            risk: "read",
            result: {
              ok: true,
              fields: {
                nodeId: message.node,
                up: true,
                version: "0.9.10",
                platform: message.node === MAC_MEMBER ? "macOS" : "Linux",
                hasSource: sources.codex || sources.desktop,
                sources,
                airgapped: message.node === PRIMARY && airgappedPrimary,
              },
            },
          });
        }
        const nodeHasSource = (message.node === PRIMARY && primaryHasSource) || message.node === MAC_MEMBER;
        if (!nodeHasSource) {
          return {
            status: 403,
            body: { ok: false, refused: "no_source", error: "This node was installed without the source tree." },
          };
        }
        if (message.node === MAC_MEMBER && message.action !== "desktop.build") {
          return ok({
            ok: false,
            result: {
              ok: false,
              greyed: true,
              reason: "This node runs macOS; this action needs Linux for now.",
            },
          });
        }
        if (message.node === PRIMARY && airgappedPrimary && ["codex.build", "desktop.build", "swe-bench.setup", "swe-bench.build-images"].includes(message.action)) {
          return ok({
            ok: false,
            result: { ok: false, refused: "airgapped", summary: "This node is air-gapped." },
          });
        }
        if (message.action === "swe-bench.status") {
          return ok({
            ok: true,
            risk: "read",
            result: {
              ok: true,
              summary: "SWE-bench ready",
              fields: {
                runs: ["nightly-20261205"],
                lists: ["verified-slice.txt"],
                files: ["default", "high-swe"],
                images: ["astropy-astropy-12907"],
                validatedCount: 39,
                rejectedCount: 2,
                smokePassed: true,
                harnessVersion: "5.0.2",
              },
            },
          });
        }
        if (message.action === "swe-bench.clean" && message.inputs.images === true && !message.stepUp) {
          return { status: 428, body: { stepUp: "required", risk: "danger" } };
        }
        const jobId = String(++jobCounter).padStart(16, "0");
        jobs.push({ id: jobId, node: message.node, action: message.action });
        return { status: 202, body: { ok: true, job: jobId, risk: "change" } };
      }
      default:
        throw new Error(`Unexpected admin message ${message.type}`);
    }
  };
  return {
    answer,
    calls,
    jobs,
    setAirgappedPrimary(next) { airgappedPrimary = next; },
  };
}

for (const host of ["web", "electron"]) {
  test(`T15 Developer switch, source gate, ineligible member switch, and A19/A4 jobs in the ${host} renderer`, async () => {
    const page = await browser.newPage({ bypassCSP: true });
    const origin = new URL(server.resolvedUrls.local[0]).origin;
    const fixture = syntheticDeveloperAdmin({ primaryHasSource: true });
    page.setDefaultTimeout(25000);
    try {
      await page.exposeFunction("answerDeveloperAdmin", fixture.answer);
      await page.route("**/*", async route => {
        const request = route.request();
        const url = new URL(request.url());
        if (url.origin !== origin) return route.abort();
        if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role: "admin", username: "ana" } });
        if (url.pathname.startsWith("/api/admin/") && host === "web") {
          const { status, body } = await answerWeb(fixture, request);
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
          if (host === "web" && message.type === "work/start") return { started: true, served_model: null };
          if (message.type === "work/send") {
            const { id } = message.message;
            if (id !== undefined) window.postMessage({ channel: "work://message", payload: { id, result: { data: [] } } });
            return;
          }
          if (message.type === "account/state") {
            return {
              reachable: true, accounts: true, signedIn: true, user: "ana",
              role: "admin", lang: "en", text: {}, local: false, apiKey: false,
            };
          }
          if (host === "electron" && message.type.startsWith("admin/")) return window.answerDeveloperAdmin(message);
          throw new Error(`Unexpected host message ${message.type}`);
        } };
      }, host);

      await page.goto(`${origin}/`);
      const button = name => page.getByRole("button", { name, exact: true });
      const link = name => page.getByRole("link", { name, exact: true });
      const nav = page.getByRole("navigation", { name: "Areas" });
      const dialog = page.getByRole("dialog");
      const target = page.getByLabel("Target node");
      // F21: tool families and long-family steps are folded; open one only when it is closed.
      const unfold = async (kind, title) => {
        const fold = page.locator(`details.${kind}`, { has: page.locator(":scope > summary", { hasText: title }) }).first();
        if (!(await fold.evaluate(element => element.open))) await fold.locator(":scope > summary").click();
      };
      const families = async () => { for (const title of ["Egress audit", "Builds from source", "Codex tests", "SWE-bench"]) await unfold("admin-developer-group", title); };

      await button("Admin").click();
      await page.getByRole("heading", { name: "Fleet overview" }).waitFor();

      // RQ-26.1: Developer area is off by default in navigation even when Primary has source.
      assert.equal(await nav.getByRole("link", { name: "Developer", exact: true }).count(), 0);

      // Settings on Primary offers the Developer switch (unchecked by default); enabling reveals Developer.
      await nav.getByRole("link", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { name: "Settings on Primary" }).waitFor();
      const devSwitch = page.getByLabel("Enable Developer area");
      assert.equal(await devSwitch.isChecked(), false);
      await devSwitch.check();
      await page.getByText("Developer area is shown in the navigation menu.").waitFor();
      await nav.getByRole("link", { name: "Developer", exact: true }).click();

      // RQ-26.2: Developer holds egress audit, builds from source, Codex tests, and SWE-bench; logs use Jobs.
      await page.getByRole("heading", { name: "Developer on Primary", exact: true }).waitFor();
      await page.getByRole("heading", { name: "Egress audit", exact: true }).waitFor();
      await page.getByRole("heading", { name: "Builds from source", exact: true }).waitFor();
      await page.getByRole("heading", { name: "Codex tests", exact: true }).waitFor();
      await page.getByRole("heading", { name: "SWE-bench", exact: true }).waitFor();
      await families();
      await page.getByText("swebench 5.0.2").waitFor();
      await page.getByText("39 validated · 2 rejected").waitFor();

      // Run egress audit -> starts A19/A4 job and opens job drawer; Open Jobs page lists the job.
      await page.getByLabel("Surface").selectOption("web");
      await button("Run egress audit").click();
      await dialog.getByRole("heading", { name: "Run egress audit on Primary" }).waitFor();
      await button("Close").click();
      await button("Open Jobs page").click();
      await page.getByRole("heading", { name: "Jobs on Primary" }).waitFor();
      await page.getByRole("row", { name: /Run egress audit\s+Primary\s+Running/ }).waitFor();

      // Return to Developer: swe-bench.clean with images raises risk to danger and requires password step-up.
      await nav.getByRole("link", { name: "Developer", exact: true }).click();
      await families();
      await unfold("admin-action", "Clean SWE-bench artefacts");
      await page.getByLabel("Also remove instance images").check();
      await button("Clean SWE-bench artefacts").click();
      await dialog.getByLabel("Your account password").fill("sample-dev-proof");
      await dialog.getByRole("button", { name: "Clean SWE-bench artefacts on Primary" }).click();
      await dialog.getByRole("heading", { name: "Clean SWE-bench artefacts on Primary" }).waitFor();
      await button("Close").click();

      // Air-gapped Net gate refuses network-marked Developer action without creating a job.
      fixture.setAirgappedPrimary(true);
      const jobsBeforeAirgap = fixture.jobs.length;
      await button("Build Ragon from source").click();
      await page.getByText("The action could not be completed.").waitFor();
      assert.equal(fixture.jobs.length, jobsBeforeAirgap);
      fixture.setAirgappedPrimary(false);

      // Non-Linux source node greys Linux-only actions while preserving desktop.build.
      await target.selectOption(MAC_MEMBER);
      await page.getByRole("heading", { name: "Developer on MacMember" }).waitFor();
      await families();
      await page.getByText("This node runs macOS; this action needs Linux for now.").waitFor();
      await button("Run Codex test suite").click();
      assert.equal(await button("Run Codex test suite").isDisabled(), true);

      // Switching to ineligible source-less Member hides Developer nav, steps off Developer view, and hides Settings switch.
      await target.selectOption(MEMBER);
      await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
      assert.equal(await nav.getByRole("link", { name: "Developer", exact: true }).count(), 0);
      assert.equal(await page.getByRole("button", { name: "Build Ragon from source" }).count(), 0);
      await nav.getByRole("link", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { name: "Settings on Member" }).waitFor();
      await page.getByText("This Admin view has no editable settings for this target.").waitFor();
      assert.equal(await page.getByLabel("Enable Developer area").count(), 0);

      // Unknown capability member also keeps Developer nav and Settings switch hidden.
      await target.selectOption(UNKNOWN_MEMBER);
      await page.getByRole("heading", { name: "Settings on UnknownMember" }).waitFor();
      await page.getByText("This Admin view has no editable settings for this target.").waitFor();
      assert.equal(await nav.getByRole("link", { name: "Developer", exact: true }).count(), 0);
      assert.equal(await page.getByLabel("Enable Developer area").count(), 0);

      // Forged direct backend request against source-less Member fails closed with 403 no_source and zero jobs.
      const jobsBeforeForged = fixture.jobs.length;
      const forgedStatus = await page.evaluate(async ({ hostName, memberId }) => {
        const payload = {
          node: memberId,
          action: "codex.build",
          inputs: { force: true, noAudit: true },
          nonce: "123e4567-e89b-42d3-a456-426614174999",
        };
        if (hostName === "electron") {
          const reply = await window.electronBridge.sendMessageFromView({ type: "admin/run", ...payload });
          return reply.status;
        }
        const reply = await fetch("/api/admin/run", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload),
        });
        return reply.status;
      }, { hostName: host, memberId: MEMBER });
      assert.equal(forgedStatus, 403);
      assert.equal(fixture.jobs.length, jobsBeforeForged);
    } finally {
      await page.close();
    }
  });

  test(`T15 mocked source-less install hides Developer Settings switch and area in the ${host} renderer`, async () => {
    const page = await browser.newPage({ bypassCSP: true });
    const origin = new URL(server.resolvedUrls.local[0]).origin;
    const fixture = syntheticDeveloperAdmin({ primaryHasSource: false });
    page.setDefaultTimeout(25000);
    try {
      await page.exposeFunction("answerSourcelessAdmin", fixture.answer);
      await page.route("**/*", async route => {
        const request = route.request();
        const url = new URL(request.url());
        if (url.origin !== origin) return route.abort();
        if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role: "admin", username: "ana" } });
        if (url.pathname.startsWith("/api/admin/") && host === "web") {
          const { status, body } = await answerWeb(fixture, request);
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
          if (host === "web" && message.type === "work/start") return { started: true, served_model: null };
          if (message.type === "work/send") {
            const { id } = message.message;
            if (id !== undefined) window.postMessage({ channel: "work://message", payload: { id, result: { data: [] } } });
            return;
          }
          if (message.type === "account/state") {
            return {
              reachable: true, accounts: true, signedIn: true, user: "ana",
              role: "admin", lang: "en", text: {}, local: false, apiKey: false,
            };
          }
          if (host === "electron" && message.type.startsWith("admin/")) return window.answerSourcelessAdmin(message);
          throw new Error(`Unexpected host message ${message.type}`);
        } };
      }, host);

      await page.goto(`${origin}/`);
      const nav = page.getByRole("navigation", { name: "Areas" });
      await page.getByRole("button", { name: "Admin", exact: true }).click();
      await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
      assert.equal(await nav.getByRole("link", { name: "Developer", exact: true }).count(), 0);
      await nav.getByRole("link", { name: "Settings", exact: true }).click();
      await page.getByRole("heading", { name: "Settings on Primary" }).waitFor();
      await page.getByText("This Admin view has no editable settings for this target.").waitFor();
      assert.equal(await page.getByLabel("Enable Developer area").count(), 0);
    } finally {
      await page.close();
    }
  });
}

function syntheticHostAdmin() {
  let jobCounter = 0;
  let primarySwapFixed = false;
  let overlayStepUp = false;
  const jobs = [];
  const bundleArchive = Buffer.from([
    0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03,
    0x0b, 0xc9, 0xc8, 0x2c, 0x56, 0x00, 0xa2, 0x44, 0x85, 0x92,
    0xd4, 0xe2, 0x12, 0x00, 0x26, 0x38, 0xeb, 0x56, 0x0d, 0x00,
    0x00, 0x00,
  ]);
  const bundleRecords = new Map();

  const checksFor = nodeId => {
    const helperReady = nodeId === PRIMARY;
    const checks = [
      primarySwapFixed && nodeId === PRIMARY
        ? {
            id: "swap",
            title: "Swap space",
            name: "Swap space",
            state: "ok",
            explanation: "Swap space meets the 64 GB floor.",
            fix: null,
          }
        : {
            id: "swap",
            title: "Swap space",
            name: "raise swap to 64 GB",
            state: "fail",
            explanation: "Swap is 16.0 GB; with too little, the kernel stalls instead of shedding cold pages.",
            fix: helperReady
              ? { kind: "action", action: "host.setup", verbs: ["swap"], manual: "ragon-admin host setup", commands: [] }
              : { kind: "manual", action: "host.root-helper.install", verbs: ["swap"], manual: "sudo ragon-admin host root-helper install", commands: [] },
          },
      {
        id: "wifi_power_save",
        title: "Wi-Fi multicast power saving",
        name: "turn off Wi-Fi power saving",
        state: "warn",
        explanation: "Wi-Fi power saving drops mDNS multicast queries on the LAN.",
        fix: {
          kind: "manual",
          action: null,
          verbs: [],
          manual: "ragon-admin host setup",
          commands: ["sudo iw dev wlan0 set power_save off"],
        },
      },
      {
        id: "earlyoom",
        title: "Out-of-memory guard (earlyoom)",
        name: "Out-of-memory guard (earlyoom)",
        state: "ok",
        explanation: "earlyoom is armed with host-safety memory thresholds.",
        fix: null,
      },
    ];
    return {
      node: nodeId,
      ok: !checks.some(item => item.state === "fail"),
      checks,
      rootHelper: {
        node: nodeId,
        installed: helperReady,
        safe: helperReady,
        current: helperReady,
        works: helperReady,
        path: "/usr/local/sbin/ragon-node-root",
        verbs: helperReady ? ["probe", "sysstat", "earlyoom", "swap", "sysctl"] : [],
        manualInstall: "sudo ragon-admin host root-helper install",
        manualRemove: "sudo ragon-admin host root-helper remove",
      },
    };
  };

  const downloadFor = (jobId, requestedNode, caller = "ana") => {
    const rec = bundleRecords.get(jobId);
    if (!rec) return { status: 404, body: { error: "No such job." } };
    if (rec.owner !== caller) {
      return { status: 403, body: { ok: false, refused: "unowned_job", error: "Only the requesting admin may download this support bundle." } };
    }
    if (requestedNode && requestedNode !== rec.node) {
      return { status: 409, body: { ok: false, refused: "wrong_node", error: "This bundle belongs to another node." } };
    }
    return {
      status: 200,
      fileName: rec.fileName,
      bytes: bundleArchive,
    };
  };

  const answer = message => {
    const ok = body => ({ status: 200, body });
    switch (message.type) {
      case "admin/nodes":
        return ok({
          primary: PRIMARY,
          nodes: [
            { id: PRIMARY, name: "Primary", state: "online" },
            { id: MEMBER, name: "Member", state: "online" },
            { id: MAC_MEMBER, name: "MacMember", state: "online" },
          ],
        });
      case "admin/catalogue":
        return ok({
          actions: {
            "dashboard.summary": { risk: "read" },
            "host.check": { risk: "read" },
            "host.setup": { risk: "risky", long: true, root: "helper" },
            "host.root-helper.status": { risk: "read" },
            "host.root-helper.install": { risk: "read", root: "manual", noKey: true },
            "host.root-helper.remove": { risk: "read", root: "manual", noKey: true },
            "diag.bundle": { risk: "read", long: true },
          },
        });
      case "admin/pick":
        if (message.list === "node.list") return ok({ items: [PRIMARY, MEMBER, MAC_MEMBER] });
        return ok({ items: [] });
      case "admin/stepUp":
        assert.equal(message.action, "host.setup");
        assert.equal(message.password, "sample-host-proof");
        return ok({ token: `host-step:${message.node}:${message.inputsHash}` });
      case "admin/job": {
        const rec = bundleRecords.get(message.job);
        if (!rec) return { status: 404, body: { error: "No such job." } };
        return ok({
          job: {
            id: rec.id,
            node: rec.node,
            action: "diag.bundle",
            state: "done",
            result: {
              ok: true,
              summary: "Support bundle ready for download.",
              fields: {
                node: rec.node,
                fileName: rec.fileName,
                byteSize: bundleArchive.byteLength,
                downloadOnly: true,
              },
            },
          },
        });
      }
      case "admin/bundleDownload": {
        const dl = downloadFor(message.job, message.node, message.caller ?? "ana");
        if (dl.status !== 200) return dl;
        return ok({
          ok: true,
          fileName: dl.fileName,
          bytesBase64: dl.bytes.toString("base64"),
        });
      }
      case "admin/run": {
        if (message.action === "dashboard.summary") {
          return ok({
            ok: true,
            risk: "read",
            result: { ok: true, fields: { nodeId: message.node, up: true, version: "0.9.10", hasSource: false } },
          });
        }
        if (message.node === MAC_MEMBER && message.action.startsWith("host.")) {
          return ok({
            ok: false,
            result: {
              ok: false,
              greyed: true,
              reason: "This node runs macOS; this action needs Linux for now.",
            },
          });
        }
        if (message.action === "host.check") {
          const fields = checksFor(message.node);
          const attention = fields.checks.filter(item => item.state !== "ok").length;
          return ok({
            ok: true,
            risk: "read",
            result: {
              ok: true,
              summary: attention === 0 ? "All host checks passed." : `${attention} host check(s) need attention.`,
              fields,
            },
          });
        }
        if (message.action === "host.root-helper.status") {
          return ok({ ok: true, risk: "read", result: { ok: true, fields: checksFor(message.node).rootHelper } });
        }
        if (message.action === "host.root-helper.install") {
          return ok({
            ok: true,
            risk: "read",
            result: {
              ok: true,
              summary: "sudo ragon-admin host root-helper install",
              fields: { manual: "sudo ragon-admin host root-helper install" },
            },
          });
        }
        if (message.action === "host.root-helper.remove") {
          return ok({
            ok: true,
            risk: "read",
            result: {
              ok: true,
              summary: "sudo ragon-admin host root-helper remove",
              fields: { manual: "sudo ragon-admin host root-helper remove" },
            },
          });
        }
        if (message.action === "host.setup") {
          if (overlayStepUp && !message.stepUp) {
            return { status: 428, body: { stepUp: "required", risk: "risky" } };
          }
          if (message.node === PRIMARY) primarySwapFixed = true;
          const jobId = String(++jobCounter).padStart(16, "0");
          jobs.push({ id: jobId, node: message.node, action: "host.setup" });
          return { status: 202, body: { ok: true, job: jobId, risk: "risky" } };
        }
        if (message.action === "diag.bundle") {
          if (message.inputs?.node !== message.node) {
            return { status: 400, body: { ok: false, refused: "wrong_node", error: "Wrong node." } };
          }
          const jobId = String(++jobCounter).padStart(16, "0");
          const label = message.node === PRIMARY ? "primary" : "member";
          const fileName = `ragon-support-${label}-${jobId}.tar.gz`;
          bundleRecords.set(jobId, { id: jobId, node: message.node, owner: "ana", fileName });
          jobs.push({ id: jobId, node: message.node, action: "diag.bundle" });
          return { status: 202, body: { ok: true, job: jobId, risk: "read" } };
        }
        throw new Error(`Unexpected action ${message.action}`);
      }
      default:
        throw new Error(`Unexpected admin message ${message.type}`);
    }
  };

  return {
    answer,
    downloadFor,
    jobs,
    setOverlayStepUp(next) { overlayStepUp = next; },
  };
}

for (const host of ["web", "electron"]) {
  test(`T15 Host health checks, confirm/step-up fix flow, manual root-helper, and download-only support bundle in the ${host} renderer`, async () => {
    const page = await browser.newPage({ bypassCSP: true });
    const origin = new URL(server.resolvedUrls.local[0]).origin;
    const fixture = syntheticHostAdmin();
    fixture.setOverlayStepUp(true);
    page.setDefaultTimeout(25000);
    try {
      await page.exposeFunction("answerHostAdmin", fixture.answer);
      await page.route("**/*", async route => {
        const request = route.request();
        const url = new URL(request.url());
        if (url.origin !== origin) return route.abort();
        if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role: "admin", username: "ana" } });
        if (url.pathname.startsWith("/api/admin/") && host === "web") {
          const dlMatch = /^\/api\/admin\/jobs\/([0-9a-f]{16})\/download$/.exec(url.pathname);
          if (dlMatch) {
            const payload = request.postDataJSON() ?? {};
            const dl = fixture.downloadFor(dlMatch[1], payload.node, payload.caller ?? "ana");
            if (dl.status !== 200) return route.fulfill({ status: dl.status, json: dl.body });
            return route.fulfill({
              status: 200,
              headers: {
                "content-type": "application/gzip",
                "content-disposition": `attachment; filename="${dl.fileName}"`,
                "cache-control": "no-store",
              },
              body: dl.bytes,
            });
          }
          const { status, body } = await answerWeb(fixture, request);
          return route.fulfill({ status, json: body });
        }
        if (/^\/(api|ragon)\//.test(url.pathname)) return route.abort();
        return route.continue();
      });
      await page.addInitScript(hostName => {
        window.ragonWindowType = hostName;
        window.savedDownloads = [];
        const origClick = HTMLAnchorElement.prototype.click;
        HTMLAnchorElement.prototype.click = function patchedClick() {
          if (this.download) {
            window.savedDownloads.push({ name: this.download, href: this.href });
            return;
          }
          return origClick.call(this);
        };
        localStorage.setItem("ragon.account.token", "sample-session");
        localStorage.setItem("ragon.prefs", JSON.stringify({ welcomed: true }));
        window.electronBridge = { async sendMessageFromView(message) {
          if (message.type === "prefs/read") return { welcomed: true };
          if (hostName === "web" && message.type === "work/start") return { started: true, served_model: null };
          if (message.type === "work/send") {
            const { id } = message.message;
            if (id !== undefined) window.postMessage({ channel: "work://message", payload: { id, result: { data: [] } } });
            return;
          }
          if (message.type === "account/state") {
            return {
              reachable: true, accounts: true, signedIn: true, user: "ana",
              role: "admin", lang: "en", text: {}, local: false, apiKey: false,
            };
          }
          if (hostName === "electron" && message.type.startsWith("admin/")) return window.answerHostAdmin(message);
          throw new Error(`Unexpected host message ${message.type}`);
        } };
      }, host);

      await page.goto(`${origin}/`);
      const button = name => page.getByRole("button", { name, exact: true });
      const link = name => page.getByRole("link", { name, exact: true });
      const nav = page.getByRole("navigation", { name: "Areas" });
      const dialog = page.getByRole("dialog");
      const target = page.getByLabel("Target node");

      await button("Admin").click();
      await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
      await nav.getByRole("link", { name: "Host", exact: true }).click();
      await page.getByRole("heading", { name: "Host on Primary", exact: true }).waitFor();

      // RQ-22.1 & RQ-11.2: Problems appear on top with plain explanation and Fix button.
      await page.getByRole("heading", { name: "Problems to fix", exact: true }).waitFor();
      await page.locator(".admin-host-problems").getByText(/Swap is 16\.0 GB/).waitFor();
      await page.getByText("Installed and verified").waitFor();

      // Fix button opens Confirmation dialog, handles 428 step-up password, starts host.setup job, and refreshes checks.
      await page.getByRole("button", { name: "Fix Swap space", exact: true }).click();
      await dialog.getByRole("button", { name: "Fix automated checks on Primary" }).click();
      await dialog.getByLabel("Your account password").fill("sample-host-proof");
      await dialog.getByRole("button", { name: "Fix automated checks on Primary" }).click();
      await dialog.getByRole("heading", { name: "Fix automated checks on Primary" }).waitFor();
      await dialog.getByRole("button", { name: "Close", exact: true }).click();
      // F20: a passed check folds into "Passed checks (N)" with no action of its own.
      await page.locator("details.admin-host-passed > summary").click();
      await page.getByText("Swap space meets the 64 GB floor.").waitFor();
      assert.equal(await page.locator('details.admin-host-passed [data-check-id="swap"] button').count(), 0);

      // Root-helper manual commands display exact terminal commands with zero system password prompt.
      await button("Show install command").click();
      await page.getByText("sudo ragon-admin host root-helper install").waitFor();
      await button("Show remove command").click();
      await page.getByText("sudo ragon-admin host root-helper remove").waitFor();

      // RQ-22.2: Make a support bundle runs job and downloads scrubbed archive on the admin's machine only.
      await button("Make a support bundle").click();
      await page.getByText(/Support bundle ready: ragon-support-primary-/).waitFor();
      await button("Download support bundle").click();
      await page.getByText(/Saved ragon-support-primary-.* to this machine\./).waitFor();
      const saved = await page.evaluate(() => window.savedDownloads);
      assert.equal(saved.length, 1);
      assert.match(saved[0].name, /^ragon-support-primary-[0-9a-f]{16}\.tar\.gz$/);

      // Wrong-node and unowned-job download requests fail closed.
      const bundleJobId = fixture.jobs.find(item => item.action === "diag.bundle").id;
      const wrongNodeStatus = await page.evaluate(async ({ hostName, memberId, jobId }) => {
        if (hostName === "electron") {
          const reply = await window.electronBridge.sendMessageFromView({
            type: "admin/bundleDownload",
            node: memberId,
            job: jobId,
          });
          return reply.status;
        }
        const reply = await fetch(`/api/admin/jobs/${jobId}/download`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ node: memberId }),
        });
        return reply.status;
      }, { hostName: host, memberId: MEMBER, jobId: bundleJobId });
      assert.equal(wrongNodeStatus, 409);

      // Switching to Member without root helper shows manual install step instead of automated Fix.
      await target.selectOption(MEMBER);
      await page.getByRole("heading", { name: "Host on Member", exact: true }).waitFor();
      await page.getByText("Not active on this node").waitFor();
      await page.getByRole("button", { name: "Show manual step Swap space", exact: true }).click();
      await page.getByText("sudo ragon-admin host root-helper install").waitFor();

      // Switching to non-Linux MacMember greys Linux host checks cleanly.
      await target.selectOption(MAC_MEMBER);
      await page.getByRole("heading", { name: "Host on MacMember", exact: true }).waitFor();
      await page.getByText("This node runs macOS; this action needs Linux for now.").waitFor();
      assert.equal(await button("Check this node").isDisabled(), true);
    } finally {
      await page.close();
    }
  });
}

function syntheticSidecarsAdmin() {
  const MAC_MEMBER = "33333333-3333-4333-8333-333333333333";
  let jobCounter = 0;
  let overlayStepUp = true;
  const jobs = [];
  const tokens = new Map();

  const stateByNode = new Map([
    [PRIMARY, {
      level: "off",
      configured: "off",
      overrideTier: null,
      configWritable: true,
      platformRefusal: null,
      lastAudit: { at: "2026-12-06T08:15:00Z", session: "web", verdict: "pass", problemCount: 0 },
      running: { searxng: true, google: true, images: true, voice: true, codex: true, code: true, docs: true, desktop: true },
    }],
    [MEMBER, {
      level: "on",
      configured: "on",
      overrideTier: "environment",
      configWritable: true,
      platformRefusal: null,
      lastAudit: null,
      running: { searxng: false, google: false, images: false, voice: true, codex: false, code: true, docs: false, desktop: false },
    }],
    [MAC_MEMBER, {
      level: "off",
      configured: "off",
      overrideTier: null,
      configWritable: true,
      platformRefusal: "This node runs macOS; this action needs Linux for now.",
      lastAudit: null,
      running: { searxng: false, google: false, images: false, voice: false, codex: false, code: false, docs: false, desktop: true },
    }],
  ]);

  const cardItems = node => {
    const s = stateByNode.get(node);
    const isPrimary = node === PRIMARY;
    return [
      {
        id: "searxng", running: s.running.searxng, enabled: s.running.searxng || isPrimary,
        state: s.running.searxng ? "running" : "absent", memoryBytes: s.running.searxng ? 134_217_728 : null,
        settings: { port: 8888, bind: "loopback", configMode: "managed", healthyEngines: s.running.searxng ? 4 : null, suspendedEngines: 0, failingEngines: 0 },
      },
      {
        id: "google", running: s.running.google, enabled: s.running.google || isPrimary,
        state: s.running.google ? "running" : "absent", memoryBytes: s.running.google ? 67_108_864 : null,
        settings: { port: 8767, bind: "loopback", connectedAccounts: isPrimary ? 2 : 0 },
      },
      {
        id: "images", running: s.running.images, enabled: s.running.images || isPrimary,
        state: s.running.images ? "running" : "absent", memoryBytes: s.running.images ? 364_904_448 : null,
        settings: { port: 8768, bind: "loopback", siglipRunning: s.running.images, storedImages: isPrimary ? 5 : 0, mcpReady: true },
      },
      {
        id: "voice", running: s.running.voice, enabled: true,
        state: s.running.voice ? "running" : "stopped", memoryBytes: s.running.voice ? 209_715_200 : null,
        settings: { port: 8100, bind: "loopback", model: "Systran/faster-whisper-small", device: "cpu" },
      },
      {
        id: "codex", running: s.running.codex, enabled: s.running.codex,
        state: s.running.codex ? "running" : "stopped", memoryBytes: s.running.codex ? 83_886_080 : null,
        settings: { binaryReady: true, mode: "daemon" },
      },
      {
        id: "code", running: null, enabled: s.running.code,
        state: s.running.code ? "ready" : "missing", memoryBytes: null,
        settings: { binaryReady: true, installedIndexers: isPrimary ? 8 : 6, totalIndexers: 8 },
      },
      {
        id: "docs", running: null, enabled: s.running.docs,
        state: s.running.docs ? "ready" : "missing", memoryBytes: null,
        settings: { binaryReady: true, runtimeReady: s.running.docs, ocrReady: isPrimary },
      },
      {
        id: "desktop", running: null, enabled: s.running.desktop,
        state: s.running.desktop ? "ready" : "missing", memoryBytes: null,
        settings: { installed: s.running.desktop, version: s.running.desktop ? "0.9.10" : null, bundledRagon: true, sandboxCovered: true },
      },
    ];
  };

  const netActions = new Set([
    "searxng.start", "searxng.status", "google.start", "google.stop", "google.status",
    "code.setup", "docs.setup", "desktop.install", "images.start", "voice.start",
  ]);
  const longActions = new Set([
    "searxng.start", "images.start", "voice.start", "code.setup", "docs.setup", "desktop.install",
  ]);

  const answer = message => {
    const ok = body => ({ status: 200, body });
    switch (message.type) {
      case "admin/nodes":
        return ok({
          primary: PRIMARY,
          nodes: [
            { id: PRIMARY, name: "Primary", state: "online" },
            { id: MEMBER, name: "Member", state: "online" },
            { id: MAC_MEMBER, name: "MacMember", state: "online" },
          ],
        });
      case "admin/catalogue":
        return ok({
          actions: {
            "dashboard.summary": { risk: "read" },
            "airgap.status": { risk: "read" },
            "airgap.set": { risk: "change" },
            "searxng.status": { risk: "read" },
            "searxng.start": { risk: "change", long: true },
            "google.status": { risk: "read" },
            "google.start": { risk: "change" },
            "google.stop": { risk: "risky" },
            "images.status": { risk: "read" },
            "images.start": { risk: "change", long: true },
            "images.stop": { risk: "risky" },
            "voice.status": { risk: "read" },
            "voice.start": { risk: "change", long: true },
            "voice.stop": { risk: "risky" },
            "codex.start": { risk: "change" },
            "codex.stop": { risk: "risky" },
            "code.setup": { risk: "change", long: true },
            "docs.setup": { risk: "change", long: true },
            "desktop.status": { risk: "read" },
            "desktop.install": { risk: "change", long: true },
          },
        });
      case "admin/stepUp": {
        if (!message.password) return { status: 403, body: { ok: false } };
        const token = `tok-${++jobCounter}`;
        tokens.set(token, { node: message.node, action: message.action, inputsHash: message.inputsHash });
        return ok({ token });
      }
      case "admin/run": {
        const s = stateByNode.get(message.node);
        if (!s) return { status: 404, body: { ok: false } };
        if (message.action === "dashboard.summary") {
          return ok({
            ok: true,
            risk: "read",
            result: {
              ok: true,
              summary: "ok",
              fields: {
                nodeId: message.node, up: true, version: "0.9.10", platform: "Linux",
                airgapped: s.level === "on", model: "qwen3.8-27b-nvfp4-dflash2", serverUp: true,
                sessions: 1, memory: { usedGb: 80, totalGb: 128, availableGb: 48 },
                gpu: { name: "NVIDIA GB10", inUse: true }, temperatureC: 50, watts: 70,
                disk: { freeGb: 600, totalGb: 1000 }, lastBackup: { state: "ok", when: "2026-12-06", detail: "" },
                bridges: { signal: false, telegram: false, matrix: false }, tags: [], fleetTags: {}, history: [], problems: [],
              },
            },
          });
        }
        // Switching the air gap off also carries the node's typed name (ragon-rs/web/src/admin/mod.rs).
        if (message.action === "airgap.set" && message.inputs?.level === "off"
          && (message.nodeName ?? message.confirm?.nodeName) !== (message.node === PRIMARY ? "Primary" : "Member")) {
          return { status: 403, body: { ok: false, refused: "node_name" } };
        }
        const risky =
          (message.action === "airgap.set" && message.inputs?.level === "off") ||
          ["google.stop", "images.stop", "voice.stop", "codex.stop"].includes(message.action);
        if (risky && overlayStepUp) {
          const bound = message.stepUp ? tokens.get(message.stepUp) : null;
          const expectedHash = createHash("sha256").update(JSON.stringify(message.inputs ?? {})).digest("hex");
          if (!bound || bound.node !== message.node || bound.action !== message.action || bound.inputsHash !== expectedHash) {
            return { status: 428, body: { stepUp: "required", risk: "risky" } };
          }
          tokens.delete(message.stepUp);
        }
        if (s.platformRefusal && (message.action.startsWith("codex.") || longActions.has(message.action))) {
          return ok({ ok: false, result: { ok: false, greyed: true, reason: s.platformRefusal } });
        }
        if (s.level === "on" && netActions.has(message.action)) {
          return ok({ ok: false, result: { ok: false, refused: "airgapped", summary: "This node is air-gapped." } });
        }
        if (message.action === "airgap.status") {
          return ok({
            ok: true,
            risk: "read",
            result: {
              ok: true,
              summary: s.level === "on" ? "Air-gap is on." : "Air-gap is off.",
              fields: {
                level: s.level,
                configured: s.configured,
                tier: s.overrideTier === "environment" ? "environment" : (s.configured === "on" ? "config" : "default"),
                overrideTier: s.overrideTier,
                configWritable: s.configWritable,
                lastAudit: s.lastAudit,
                items: cardItems(message.node),
              },
            },
          });
        }
        if (message.action === "searxng.status") {
          return ok({ ok: true, risk: "read", result: { ok: true, summary: "ok", fields: cardItems(message.node)[0] } });
        }
        if (message.action === "airgap.set") {
          const wanted = message.inputs?.level;
          if (wanted === "off" && s.overrideTier === "environment") {
            return ok({
              ok: false,
              result: {
                ok: false,
                refused: "stricter_tier",
                summary: "Air-gap stays on: DREAMFERENCE_RAGON_AIRGAPPED holds this node air-gapped.",
              },
            });
          }
          s.configured = wanted;
          s.level = wanted;
          return ok({
            ok: true,
            risk: wanted === "off" ? "risky" : "change",
            result: {
              ok: true,
              summary: wanted === "on" ? "Air-gap switched on for this node." : "Air-gap switched off for this node.",
              fields: {
                level: s.level,
                configured: s.configured,
                tier: s.configured === "on" ? "config" : "default",
                overrideTier: null,
                configWritable: true,
                lastAudit: s.lastAudit,
                items: cardItems(message.node),
              },
            },
          });
        }
        if (message.action === "desktop.install") {
          return { status: 503, body: { ok: false } };
        }
        const prefix = message.action.split(".")[0];
        if (message.action.endsWith(".stop")) s.running[prefix] = false;
        if (message.action.endsWith(".start") || message.action.endsWith(".setup")) s.running[prefix] = true;
        if (longActions.has(message.action)) {
          const id = (++jobCounter).toString(16).padStart(16, "0");
          jobs.push({ id, node: message.node, action: message.action });
          return { status: 202, body: { ok: true, job: id, risk: "change" } };
        }
        return ok({ ok: true, risk: risky ? "risky" : "change", result: { ok: true, summary: `${message.action} done.` } });
      }
      case "admin/cancel":
        return ok({ ok: true });
      default:
        throw new Error(`Unexpected admin message ${message.type}`);
    }
  };

  return { answer, jobs, MAC_MEMBER };
}

for (const host of ["web", "electron"]) {
  test(`T15 Sidecars cards, air-gap switch, stricter-tier refusal, last audit, and Net disabling in the ${host} renderer`, async () => {
    const page = await browser.newPage({ bypassCSP: true });
    const origin = new URL(server.resolvedUrls.local[0]).origin;
    const fixture = syntheticSidecarsAdmin();
    page.setDefaultTimeout(25000);
    try {
      // The desktop app's main process vets every message before it sends it (desktop/shared/policy.ts).
      const { vetAdminMessage } = await server.ssrLoadModule(join(server.config.root, "../shared/policy.ts"));
      await page.exposeFunction("answerSidecarsAdmin", message => {
        if (message.type === "admin/run") vetAdminMessage(message);
        return fixture.answer(message);
      });
      await page.route("**/*", async route => {
        const request = route.request();
        const url = new URL(request.url());
        if (url.origin !== origin) return route.abort();
        if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role: "admin", username: "ana" } });
        if (url.pathname.startsWith("/api/admin/") && host === "web") {
          const { status, body } = await answerWeb(fixture, request);
          return route.fulfill({ status, json: body });
        }
        if (/^\/(api|ragon)\//.test(url.pathname)) return route.abort();
        return route.continue();
      });
      await page.addInitScript(hostName => {
        window.ragonWindowType = hostName;
        localStorage.setItem("ragon.account.token", "sample-session");
        localStorage.setItem("ragon.prefs", JSON.stringify({ welcomed: true }));
        window.electronBridge = { async sendMessageFromView(message) {
          if (message.type === "prefs/read") return { welcomed: true };
          if (hostName === "web" && message.type === "work/start") return { started: true, served_model: null };
          if (message.type === "work/send") {
            const { id } = message.message;
            if (id !== undefined) window.postMessage({ channel: "work://message", payload: { id, result: { data: [] } } });
            return;
          }
          if (message.type === "account/state") {
            return {
              reachable: true, accounts: true, signedIn: true, user: "ana",
              role: "admin", lang: "en", text: {}, local: false, apiKey: false,
            };
          }
          if (hostName === "electron" && message.type.startsWith("admin/")) return window.answerSidecarsAdmin(message);
          throw new Error(`Unexpected host message ${message.type}`);
        } };
      }, host);

      await page.goto(`${origin}/`);
      const button = name => page.getByRole("button", { name, exact: true });
      const link = name => page.getByRole("link", { name, exact: true });
      const nav = page.getByRole("navigation", { name: "Areas" });
      const dialog = page.getByRole("dialog");
      const target = page.getByLabel("Target node");

      await button("Admin").click();
      await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
      await nav.getByRole("link", { name: "Sidecars", exact: true }).click();
      await page.getByRole("heading", { name: "Sidecars on Primary", exact: true }).waitFor();

      // RQ-49.2 & §9: Air-gap switch, plain explanation, and last egress audit date/verdict render.
      await page.getByRole("heading", { name: "Air-gap mode · Primary", exact: true }).waitFor();
      await page.getByText(/Turning air-gap on puts every sandboxed agent command into an empty network namespace/).waitFor();
      await page.getByText("Passed (web) · 2026-12-06 08:15:00Z").waitFor();

      // RQ-49.1: All eight §7.12 sidecar and web-tool cards render with running, memory, settings, and restart.
      for (const heading of [
        "SearXNG search",
        "Google service",
        "Image search",
        "Voice transcription",
        "Ragon app-server daemon",
        "Code index (`ragon-code`)",
        "Local file index (`ragon-docs`)",
        "Desktop app",
      ]) {
        await page.getByRole("heading", { name: heading, exact: true }).waitFor();
      }
      await page.getByText("128.0 MiB").waitFor();
      // F20: settings fold under each service row's "More actions and settings".
      // Open every row so the folded controls (Start, Restart, settings) are in the accessibility tree.
      for (const fold of await page.locator("details.admin-sidecar-more").all()) {
        if (!(await fold.evaluate(element => element.open))) await fold.locator(":scope > summary").click();
      }
      await page.getByText(/engines: 4 ok/).waitFor();

      // Switch air-gap ON (`change` risk): disables Net actions with "This node is air-gapped.", image search and voice among them.
      await button("Turn on air-gap").click();
      await page.getByText("Air-gap switched on for this node.").waitFor();
      assert.equal(await button("Start SearXNG").isDisabled(), true);
      assert.equal(await button("Start Google service").isDisabled(), true);
      assert.equal(await button("Set up code index tools").isDisabled(), true);
      assert.equal(await button("Set up local file index").isDisabled(), true);
      // The web server refuses `desktop.install` (tracker #1164): the card shows what to type on the node.
      assert.equal(await button("Install desktop prerequisites").count(), 0);
      await page.getByText("ragon-admin desktop install", { exact: true }).waitFor();
      await page.getByText("This node is air-gapped.").first().waitFor();

      // Starting image search or voice pulls an image and goes online (tracker #2332): no job, the button is off.
      // F20: a running service shows Stop up front; Start and Restart sit in its folded "More actions and settings".
      const voiceMore = page.locator("details.admin-sidecar-more", { has: page.locator(":scope > summary", { hasText: "Voice" }) }).first();
      if (!(await voiceMore.evaluate(element => element.open))) await voiceMore.locator(":scope > summary").click();
      assert.equal(await button("Start voice sidecar").isDisabled(), true);
      assert.equal(await button("Start image search").isDisabled(), true);
      assert.equal(fixture.jobs.length, 0);

      // Direct forged Net request while air-gapped is refused by backend with zero new jobs.
      const forgedNet = await page.evaluate(async ({ hostName, primaryId }) => {
        const payload = {
          node: primaryId,
          action: "searxng.start",
          inputs: {},
          nonce: "123e4567-e89b-42d3-a456-426614174888",
        };
        if (hostName === "electron") {
          return window.electronBridge.sendMessageFromView({ type: "admin/run", ...payload });
        }
        const reply = await fetch("/api/admin/run", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload),
        });
        return { status: reply.status, body: await reply.json() };
      }, { hostName: host, primaryId: PRIMARY });
      assert.equal(forgedNet.body.ok, false);
      assert.equal(fixture.jobs.length, 0);

      // Turning air-gap OFF is `danger` (owner Q76b): the password and the node's typed name, both.
      const turnOff = async (node, password) => {
        await button("Turn off air-gap").click();
        const confirm = dialog.getByRole("button", { name: `Turn off air-gap on ${node}` });
        await dialog.getByLabel("Your account password").fill(password);
        assert.equal(await confirm.isDisabled(), true);
        await dialog.getByLabel(`Type ${node} to confirm.`).fill(node);
        await confirm.click();
      };
      await turnOff("Primary", "sample-airgap-proof");
      await page.getByText("Air-gap switched off for this node.").waitFor();
      await button("Start SearXNG").and(page.locator(":enabled")).waitFor();

      // Switching to Member with DREAMFERENCE_RAGON_AIRGAPPED stricter-tier override refuses lowering to `off`.
      await target.selectOption(MEMBER);
      await page.getByRole("heading", { name: "Sidecars on Member", exact: true }).waitFor();
      await page.getByText("Held air-gapped by DREAMFERENCE_RAGON_AIRGAPPED in the node environment.").waitFor();
      await page.getByText("No egress audit recorded on this node yet.").waitFor();
      await turnOff("Member", "sample-member-proof");
      await page.getByText("Air-gap stays on: DREAMFERENCE_RAGON_AIRGAPPED holds this node air-gapped.").waitFor();
      assert.equal(await button("Start SearXNG").isDisabled(), true);

      // Switching to non-Linux MacMember greys Linux-only daemon action cleanly.
      await target.selectOption(fixture.MAC_MEMBER);
      await page.getByRole("heading", { name: "Sidecars on MacMember", exact: true }).waitFor();
      await button("Start app-server daemon").click();
      await page.getByText("This node runs macOS; this action needs Linux for now.").waitFor();
      assert.equal(await button("Start app-server daemon").isDisabled(), true);
    } finally {
      await page.close();
    }
  });
}

function syntheticKeysAdmin({ mintCatalogue } = {}) {
  const MISMATCH_MEMBER = "44444444-4444-4444-8444-444444444444";
  const OFFLINE_MEMBER = "55555555-5555-4555-8555-555555555555";
  const UID_ANA = "0123456789abcdef0123456789abcdef";
  const UID_BO = "fedcba9876543210fedcba9876543210";
  const KREF_ANA = "11112222333344445555666677778888";
  const KREF_BO = "9999aaaabbbbccccddddeeeeffff0000";
  const PLANTED_RAW_KEY = `sk-ragon-${"q".repeat(43)}`;
  const MINTED_VALUE = "synthetic-once-value";
  const PLANTED_HASH = "e".repeat(64);
  const tokens = new Map();
  let tokenSeq = 0;
  const runCalls = [];

  const regularKeys = [
    {
      selector: `${UID_ANA}:${KREF_ANA}`,
      accountId: UID_ANA,
      username: "ana",
      keyId: KREF_ANA,
      name: "workstation-cli",
      created: 1_764_600_000,
      lastUse: 1_764_800_000,
      revokedAt: null,
      status: "active",
      revocable: true,
    },
    {
      selector: `${UID_BO}:${KREF_BO}`,
      accountId: UID_BO,
      username: "bo",
      keyId: KREF_BO,
      name: "ci-runner",
      created: 1_764_700_000,
      lastUse: null,
      revokedAt: null,
      status: "active",
      revocable: true,
    },
  ];
  let adminKeys = [
    {
      id: `${UID_ANA}:ops-audit`,
      key: "ops-audit",
      name: "ops-audit",
      accountId: UID_ANA,
      username: "ana",
      actions: ["dashboard.summary", "cert.list"],
      created: 1_764_750_000,
      expires: 1_767_000_000,
      lastUse: 1_764_804_000,
      revocable: true,
    },
  ];

  const primaryFpCa = "a".repeat(64);
  const primaryFpLeaf = "b".repeat(64);
  const memberFpCa = "c".repeat(64);
  const memberFpLeaf = "d".repeat(64);

  const certsForNode = nodeId => {
    if (nodeId === PRIMARY) {
      return {
        nodeId: PRIMARY,
        certificatesUnavailable: false,
        certificatesReason: null,
        certificates: [
          {
            nodeId: PRIMARY,
            service: "model_gate_ca",
            state: "available",
            renewal: "unavailable",
            revocation: "unavailable",
            renewable: false,
            revocable: false,
            evidence: "local_trust_anchor",
            expiresAt: "2035-12-01T00:00:00Z",
            fingerprint: primaryFpCa,
            issuerFingerprint: primaryFpCa,
          },
          {
            nodeId: PRIMARY,
            service: "model_gate",
            state: "available",
            renewal: "unavailable",
            revocation: "unavailable",
            renewable: false,
            revocable: false,
            evidence: "configured_listener_file",
            expiresAt: new Date(Date.now() + 10 * 86_400_000).toISOString().replace(/\.\d+Z$/, "Z"),
            fingerprint: primaryFpLeaf,
            issuerFingerprint: primaryFpCa,
            servesWebListener: true,
          },
          {
            nodeId: PRIMARY,
            service: "overlay_ca",
            state: "not_configured",
            renewal: "unavailable",
            revocation: "unavailable",
            renewable: false,
            revocable: false,
            reason: "remote_access_not_configured",
          },
          {
            nodeId: PRIMARY,
            service: "remote_control_plane",
            state: "not_configured",
            renewal: "unavailable",
            revocation: "unavailable",
            renewable: false,
            revocable: false,
            reason: "remote_access_not_configured",
          },
          {
            nodeId: PRIMARY,
            service: "remote_relay",
            state: "available",
            renewal: "unavailable",
            revocation: "unavailable",
            renewable: false,
            revocable: false,
            evidence: "locally_issued",
            expiresAt: "2024-05-01T00:00:00Z",
            fingerprint: "1".repeat(64),
            issuerFingerprint: primaryFpCa,
          },
        ],
      };
    }
    if (nodeId === MEMBER) {
      return {
        nodeId: MEMBER,
        certificatesUnavailable: false,
        certificatesReason: null,
        certificates: [
          {
            nodeId: MEMBER,
            service: "model_gate_ca",
            state: "available",
            renewal: "unavailable",
            revocation: "unavailable",
            renewable: false,
            revocable: false,
            evidence: "local_trust_anchor",
            expiresAt: "2035-12-01T00:00:00Z",
            fingerprint: memberFpCa,
            issuerFingerprint: memberFpCa,
          },
          {
            nodeId: MEMBER,
            service: "model_gate",
            state: "available",
            renewal: "unavailable",
            revocation: "unavailable",
            renewable: false,
            revocable: false,
            evidence: "configured_listener_file",
            expiresAt: "2028-04-01T00:00:00Z",
            fingerprint: memberFpLeaf,
            issuerFingerprint: memberFpCa,
          },
        ],
      };
    }
    if (nodeId === MISMATCH_MEMBER) {
      // Provider reports PRIMARY's UUID when MISMATCH_MEMBER was selected: must fail closed!
      return {
        nodeId: PRIMARY,
        certificatesUnavailable: false,
        certificatesReason: null,
        certificates: [
          {
            nodeId: PRIMARY,
            service: "model_gate",
            state: "available",
            evidence: "configured_listener_file",
            expiresAt: "2028-04-01T00:00:00Z",
            fingerprint: primaryFpLeaf,
            issuerFingerprint: primaryFpCa,
          },
        ],
      };
    }
    return {
      nodeId: null,
      certificatesUnavailable: true,
      certificatesReason: "node_disconnected",
      certificates: [],
    };
  };

  const answer = message => {
    const ok = body => ({ status: 200, body });
    switch (message.type) {
      case "admin/nodes":
        return ok({
          primary: PRIMARY,
          nodes: [
            { id: PRIMARY, name: "Primary", state: "online" },
            { id: MEMBER, name: "Member", state: "online" },
            { id: MISMATCH_MEMBER, name: "MismatchNode", state: "online" },
            { id: OFFLINE_MEMBER, name: "OfflineNode", state: "offline" },
          ],
        });
      case "admin/catalogue":
        return ok({
          actions: {
            "dashboard.summary": { risk: "read" },
            "cert.list": { risk: "read" },
            "cert.renew": { risk: "change" },
            "cert.revoke": { risk: "risky", cuts: true },
            "admin.key.list": { risk: "read" },
            "admin.key.revoke": { risk: "change" },
            "node.user.list": { risk: "read" },
            "node.user.stop": { risk: "risky" },
            ...mintCatalogue,
          },
          messages: {},
        });
      case "admin/pick": {
        if (message.list === "node.list") {
          return ok({ items: [PRIMARY, MEMBER, MISMATCH_MEMBER, OFFLINE_MEMBER] });
        }
        if (message.list === "cert.list") return ok({ items: [] });
        if (message.list === "node.user.list") return ok({ items: ["ana", "bo"] });
        if (message.list === "node.user.keys") {
          return ok({
            items: regularKeys.filter(k => k.status === "active" && k.selector).map(k => k.selector),
          });
        }
        if (message.list === "admin.keys") {
          return ok({ items: adminKeys.map(k => k.key) });
        }
        return ok({ items: [] });
      }
      case "admin/stepUp": {
        if (message.action === "admin.key.mint" && message.password !== "sample-proof") {
          return { status: 403, body: { error: "bad password" } };
        }
        if (!message.password) return { status: 403, body: { error: "bad password" } };
        const tok = `keys-step-${++tokenSeq}`;
        tokens.set(tok, `${message.node}:${message.action}:${message.inputsHash}`);
        return ok({ token: tok, expiresIn: 120 });
      }
      case "admin/run": {
        runCalls.push({ node: message.node, action: message.action, inputs: message.inputs });
        if (message.action === "dashboard.summary") {
          return ok({
            ok: true,
            risk: "read",
            result: {
              ok: true,
              summary: "ok",
              fields: {
                nodeId: message.node,
                up: message.node !== OFFLINE_MEMBER,
                version: "0.9.10",
                platform: "Linux",
                hasSource: false,
                sources: { codex: false, desktop: false },
                airgapped: false,
                model: "qwen3.8-27b-nvfp4-dflash2",
                serverUp: true,
                sessions: 1,
                memory: { usedGb: 72, totalGb: 128, availableGb: 56 },
                gpu: { name: "NVIDIA GB10", inUse: true },
                temperatureC: 50,
                watts: 65,
                disk: { freeGb: 500, totalGb: 1000 },
                lastBackup: { state: "ok", when: "2026-12-06", detail: "" },
                bridges: { signal: false, telegram: false, matrix: false },
                tags: [],
                fleetTags: {},
                history: [],
                problems: [],
              },
            },
          });
        }
        if (message.action === "cert.list") {
          const certData = certsForNode(message.node);
          return ok({
            ok: true,
            risk: "read",
            result: {
              ok: true,
              summary: "Certificate and API key inventory ready.",
              fields: {
                ...certData,
                regularKeys: regularKeys.map(item => ({ ...item })),
                regularKeysUnavailable: false,
                adminKeys: adminKeys.map(item => ({ ...item, actions: [...item.actions] })),
                adminKeysUnavailable: false,
              },
            },
          });
        }
        if (message.action === "cert.renew" || message.action === "cert.revoke") {
          const reason =
            "Certificate renewal and revocation are unavailable pending authoritative provider enforcement.";
          return ok({
            ok: false,
            risk: message.action === "cert.revoke" ? "risky" : "change",
            result: {
              ok: false,
              greyed: true,
              refused: "cert_lifecycle_unavailable",
              reason,
              summary: reason,
            },
          });
        }
        if (message.action === "node.user.stop") {
          if (!message.stepUp) {
            return { status: 428, body: { stepUp: "required", risk: "risky" } };
          }
          if (!tokens.has(message.stepUp)) {
            return { status: 403, body: { error: "bad step-up" } };
          }
          tokens.delete(message.stepUp);
          const { name, key } = message.inputs ?? {};
          const found = regularKeys.find(
            item => item.status === "active" && item.username === name && item.selector === key,
          );
          if (!found) return { status: 400, body: { ok: false } };
          found.status = "revoked";
          found.revocable = false;
          found.selector = null;
          found.revokedAt = 1_764_805_000;
          return ok({
            ok: true,
            risk: "risky",
            result: {
              ok: true,
              summary: `API key ${found.name} of ${found.username} revoked.`,
              fields: { name: found.name, last_use: found.lastUse },
            },
          });
        }
        if (message.action === "admin.key.mint") {
          const inputsHash = createHash("sha256").update(JSON.stringify(message.inputs)).digest("hex");
          if (message.node !== PRIMARY || tokens.get(message.stepUp) !== `${PRIMARY}:admin.key.mint:${inputsHash}`) {
            return { status: 428, body: { stepUp: "required", risk: "danger" } };
          }
          tokens.delete(message.stepUp);
          const { name, scope, actions, expires } = message.inputs;
          if (!Array.isArray(actions) || expires !== "90d" || scope !== "admin") return { status: 400, body: { ok: false } };
          adminKeys.push({
            name, key: name, scope, actions, created: 1_764_750_000, expires: 1_772_526_000, revocable: true,
          });
          return ok({ ok: true, risk: "danger", result: { ok: true, once: { key: MINTED_VALUE } } });
        }
        if (message.action === "admin.key.revoke") {
          const keyName = message.inputs?.key;
          const found = adminKeys.find(item => item.key === keyName);
          if (!found) return { status: 400, body: { ok: false } };
          adminKeys = adminKeys.filter(item => item.key !== keyName);
          return ok({
            ok: true,
            risk: "change",
            result: { ok: true, summary: `Admin API key ${keyName} revoked.` },
          });
        }
        throw new Error(`Unexpected run action ${message.action}`);
      }
      default:
        throw new Error(`Unexpected admin message ${message.type}`);
    }
  };

  return {
    answer,
    runCalls,
    MISMATCH_MEMBER,
    OFFLINE_MEMBER,
    MINTED_VALUE,
    PLANTED_RAW_KEY,
    PLANTED_HASH,
    primaryFpLeaf,
    memberFpLeaf,
  };
}

async function stubKeysRenderer(page, origin, host, fixture, wirePayloads, mintRequests) {
  async function exchange(request) {
    if (mintRequests && new URL(request.url()).pathname.endsWith("/admin-keys:mint")) {
      mintRequests.push({
        path: new URL(request.url()).pathname, method: request.method(),
        body: request.postDataJSON(), stepUp: request.headers()["admin-step-up"],
      });
    }
    return answerWeb(fixture, request);
  }
  let forwarder;
  if (host === "electron" && mintRequests) {
    const { AdminForwarder } = await server.ssrLoadModule("/@fs" +
      new URL("../../../electron/src/admin-forward.ts", import.meta.url).pathname);
    forwarder = new AdminForwarder(async () => ({
      url: "https://primary.example", nodeId: PRIMARY, token: "sample-session",
    }), async request => {
      const { status, body } = await exchange({
        url: () => request.url, method: () => request.method,
        headers: () => Object.fromEntries(Object.entries(request.headers).map(([name, value]) => [name.toLowerCase(), value])),
        postDataJSON: () => JSON.parse(request.body),
      });
      return { status, body: JSON.stringify(body) };
    }, async () => "sample-ca");
  }
  await page.exposeFunction("answerKeysAdmin", async message => {
    const out = forwarder ? await forwarder.forward(message) : fixture.answer(message);
    wirePayloads.push(JSON.stringify(out));
    return out;
  });
  await page.route("**/*", async route => {
    const request = route.request();
    const url = new URL(request.url());
    if (url.origin !== origin) return route.abort();
    if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role: "admin", username: "ana" } });
    if (url.pathname.startsWith("/api/admin/") && host === "web") {
      const { status, body } = await exchange(request);
      wirePayloads.push(JSON.stringify(body));
      return route.fulfill({ status, json: body });
    }
    if (/^\/(api|ragon)\//.test(url.pathname)) return route.abort();
    return route.continue();
  });
  await page.addInitScript(hostName => {
    window.ragonWindowType = hostName;
    localStorage.setItem("ragon.account.token", "sample-session");
    localStorage.setItem("ragon.prefs", JSON.stringify({ welcomed: true }));
    window.electronBridge = {
      async sendMessageFromView(message) {
        if (message.type === "prefs/read") return { welcomed: true };
        if (hostName === "web" && message.type === "work/start") return { started: true, served_model: null };
        if (message.type === "work/send") {
          const { id } = message.message;
          if (id !== undefined) window.postMessage({ channel: "work://message", payload: { id, result: { data: [] } } });
          return;
        }
        if (message.type === "account/state") {
          return {
            reachable: true, accounts: true, signedIn: true, user: "ana",
            role: "admin", lang: "en", text: {}, local: false, apiKey: false,
          };
        }
        if (hostName === "electron" && message.type.startsWith("admin/")) return window.answerKeysAdmin(message);
        throw new Error(`Unexpected host message ${message.type}`);
      },
    };
  }, host);

}

for (const host of ["web", "electron"]) {
  test(`T15 Keys & Certificates inventory, expiry warnings, parked cert mutations, key revocation, and node binding in the ${host} renderer`, async () => {
    const page = await browser.newPage({ bypassCSP: true });
    const origin = new URL(server.resolvedUrls.local[0]).origin;
    const fixture = syntheticKeysAdmin();
    const wirePayloads = [];
    page.setDefaultTimeout(25000);
    try {
      await stubKeysRenderer(page, origin, host, fixture, wirePayloads);
      await page.goto(`${origin}/`);
      const button = name => page.getByRole("button", { name, exact: true });
      const link = name => page.getByRole("link", { name, exact: true });
      const nav = page.getByRole("navigation", { name: "Areas" });
      const dialog = page.getByRole("dialog");
      const target = page.getByLabel("Target node");

      await button("Admin").click();
      await page.getByRole("heading", { name: "Fleet overview" }).waitFor();
      await nav.getByRole("link", { name: "Keys and certificates", exact: true }).click();
      await page.getByRole("heading", { name: "Keys and certificates", exact: true }).waitFor();

      // RQ-56.1: Verified node UUID, service rows, fingerprints, expiry warnings (expired + soon), and disabled mutations.
      await page.getByText(`Verified node UUID: ${PRIMARY}`).waitFor();
      await page.getByText(fixture.primaryFpLeaf).waitFor();
      await page.getByText("1 certificate(s) on this node have expired. Connections that verify certificate validity will fail.").waitFor();
      await page.getByText("1 certificate(s) on this node expire within 30 days.").waitFor();
      await page.getByText("Certificate renewal and revocation are unavailable pending authoritative provider enforcement.").waitFor();
      assert.equal(await page.getByRole("button", { name: "Renew certificate (Node TLS listener (Web & Model Gate))" }).isDisabled(), true);
      assert.equal(await page.getByRole("button", { name: "Revoke certificate (Node TLS listener (Web & Model Gate))" }).isDisabled(), true);

      // Direct forged `cert.renew` / `cert.revoke` calls return structured `cert_lifecycle_unavailable` refusal.
      const forgedRenew = await page.evaluate(async ({ hostName, primaryId }) => {
        const payload = {
          node: primaryId,
          action: "cert.renew",
          inputs: { cert: "model_gate" },
          nonce: "123e4567-e89b-42d3-a456-426614174991",
        };
        if (hostName === "electron") {
          return window.electronBridge.sendMessageFromView({ type: "admin/run", ...payload });
        }
        const reply = await fetch("/api/admin/run", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload),
        });
        return { status: reply.status, body: await reply.json() };
      }, { hostName: host, primaryId: PRIMARY });
      assert.equal(forgedRenew.body.ok, false);
      assert.equal(forgedRenew.body.result.refused, "cert_lifecycle_unavailable");

      // RQ-56.2: All-users regular API keys + Admin API keys render without any key values.
      await page.getByText("workstation-cli").waitFor();
      await page.getByText("ci-runner").waitFor();
      await page.getByText("ops-audit").waitFor();

      // Switch to Member: Member's certificate fingerprint renders, AND primary's all-users keys remain revocable!
      await target.selectOption(MEMBER);
      await page.getByRole("heading", { name: "Keys and certificates", exact: true }).waitFor();
      await page.getByText(`Verified node UUID: ${MEMBER}`).waitFor();
      await page.getByText(fixture.memberFpLeaf).waitFor();

      // Revoke bo's regular API key while viewing Member (`node.user.stop` with 428 step-up flow).
      await page.locator('summary[aria-label="Actions for ci-runner (bo)"]').click();
      await page.getByRole("button", { name: "Revoke API key ci-runner (bo)", exact: true }).click();
      await dialog.getByRole("button", { name: "Revoke key on Member" }).click();
      await dialog.getByLabel("Your account password").fill("sample-stepup-proof");
      await dialog.getByRole("button", { name: "Revoke key on Member" }).click();
      await page.getByText("API key ci-runner of bo revoked.").waitFor();
      assert.equal(await page.getByRole("button", { name: "Revoke API key ci-runner (bo)" }).count(), 0);

      // Revoke scoped Admin API key `ops-audit` (`admin.key.revoke`).
      await page.locator('summary[aria-label="Actions for ops-audit (ana)"]').click();
      await page.getByRole("button", { name: "Revoke admin key ops-audit (ana)", exact: true }).click();
      await dialog.getByRole("button", { name: "Revoke admin key on Member" }).click();
      await page.getByText("Admin API key ops-audit revoked.").waitFor();
      await page.getByText("No scoped Admin API keys are active.").waitFor();

      // Switching to MismatchNode fails closed on node UUID mismatch while keeping primary regular keys visible.
      await target.selectOption(fixture.MISMATCH_MEMBER);
      await page.getByRole("heading", { name: "Keys and certificates", exact: true }).waitFor();
      await page.getByText("Certificate inventory unavailable: the reported node UUID did not match the selected node.").waitFor();
      assert.equal(await page.getByText(fixture.primaryFpLeaf).count(), 0);
      await page.getByText("workstation-cli").waitFor();

      // Switching to OfflineNode shows disconnected certificate inventory state while keeping primary regular keys visible.
      await target.selectOption(fixture.OFFLINE_MEMBER);
      await page.getByRole("heading", { name: "Keys and certificates", exact: true }).waitFor();
      await page.getByText("Certificate inventory unavailable: the selected node could not be reached.").waitFor();
      await page.getByText("workstation-cli").waitFor();

      // Zero key values, key hashes, or PEM material anywhere in DOM or wire answers.
      const domText = await page.content();
      for (const blob of [domText, ...wirePayloads]) {
        assert.equal(blob.includes("sk-ragon-"), false);
        assert.equal(blob.includes(fixture.PLANTED_RAW_KEY), false);
        assert.equal(blob.includes(fixture.PLANTED_HASH), false);
        assert.equal(blob.includes("-----BEGIN"), false);
      }
    } finally {
      await page.close();
    }
  });
}

test("admin_mode_labels_fit_in_german_and_russian", async () => {
  const origin = new URL(server.resolvedUrls.local[0]).origin;
  const wrapped = [];
  for (const [locale, width, labels] of [
    ["de", 1280, ["Fragen", "Arbeiten", "Verwaltung"]],
    ["ru", 1280, ["Спросить", "Работать", "Админ"]],
    ["ar", 390, ["اسأل", "عمل", "الإدارة"]],
  ]) {
    const page = await browser.newPage({ bypassCSP: true, viewport: { width, height: 860 } });
    try {
      await page.addInitScript(language => localStorage.setItem("ragon.language", language), locale);
      await stubKeysRenderer(page, origin, "web", syntheticKeysAdmin(), [], []);
      const adminUrl = `${origin}/?admin-preview&admin=dashboard`;
      await page.goto(adminUrl);

      const modes = page.locator(".admin-shell > aside > nav.views");
      await modes.getByRole("button", { name: labels[2], exact: true }).waitFor();
      if (locale === "ar") assert.equal(await modes.evaluate(nav => getComputedStyle(nav).direction), "rtl");

      for (const label of labels) {
        const button = modes.getByRole("button", { name: label, exact: true });
        const layout = await button.evaluate(element => {
          const range = document.createRange();
          range.selectNodeContents(element);
          const lines = [...new Set([...range.getClientRects()].map(rect => rect.top))];
          const bounds = element.getBoundingClientRect();
          const nav = element.parentElement.getBoundingClientRect();
          return { lines: lines.length, inside: bounds.left >= nav.left && bounds.right <= nav.right };
        });
        assert.equal(layout.inside, true, `${locale}: ${label} is inside the mode navigation`);
        if (layout.lines !== 1) wrapped.push(`${locale}: ${label}`);
        await button.click({ trial: true });
      }
      await modes.getByRole("button", { name: labels[0], exact: true }).click();
      await modes.waitFor({ state: "detached" });
      await page.goto(adminUrl);
      await modes.getByRole("button", { name: labels[1], exact: true }).click();
      await modes.waitFor({ state: "detached" });
    } finally {
      await page.close();
    }
  }
  const checkLines = () => assert.deepEqual(wrapped, [], "translated mode labels broken across lines");
  // Strict expected failure for bug #5910. The red proof runs the bare assertion.
  if (process.env.RAGON_SHOW_5910_FAILURE) checkLines();
  else assert.throws(checkLines, { message: /translated mode labels broken across lines/ });
});

test("Usage export downloads the report the page shows (tracker 714)", async () => {
  const context = await browser.newContext({ bypassCSP: true, acceptDownloads: true });
  const page = await context.newPage();
  page.setDefaultTimeout(25000);
  const origin = new URL(server.resolvedUrls.local[0]).origin;
  const rows = [
    { key: "ana", devices: 2, sessions: 1, tokens: 1500, keys: 1 },
    { key: "=cmd|calc", devices: 0, sessions: 0, tokens: 7, keys: 0 },
  ];
  const asked = [];
  const fixture = { answer(message) {
    if (message.type === "admin/nodes") {
      return { status: 200, body: { primary: PRIMARY, nodes: [{ id: PRIMARY, name: "Primary", state: "online" }] } };
    }
    if (message.type === "admin/catalogue") {
      return { status: 200, body: { actions: { "node.user.usage": { risk: "read" } } } };
    }
    if (message.type === "admin/run" && message.action === "node.user.usage") {
      asked.push(message.inputs);
      return { status: 200, body: { ok: true, result: { summary: JSON.stringify({ rows }) } } };
    }
    return { status: 404, body: {} };
  } };
  try {
    await page.route("**/*", async route => {
      const url = new URL(route.request().url());
      if (url.origin !== origin) return route.abort();
      if (url.pathname === "/ragon/v1/users/me") return route.fulfill({ json: { role: "admin", username: "sample-account" } });
      if (url.pathname.startsWith("/api/admin/")) {
        const { status, body } = await answerWeb(fixture, route.request());
        return route.fulfill({ status, json: body });
      }
      if (/^\/(api|ragon)\//.test(url.pathname)) return route.abort();
      return route.continue();
    });
    await page.addInitScript(() => {
      window.ragonWindowType = "web";
      localStorage.setItem("ragon.account.token", "sample-session");
      localStorage.setItem("ragon.prefs", JSON.stringify({ welcomed: true }));
      window.electronBridge = { async sendMessageFromView(message) {
        if (message.type === "prefs/read") return { welcomed: true };
        if (message.type === "account/state") return { reachable: true, accounts: true,
          signedIn: true, user: "sample-account", role: "admin", local: false,
          apiKey: false, lang: "en", text: {} };
        if (message.type === "work/start") return { started: true, served_model: null };
      } };
    });
    await page.goto(origin);
    await page.getByRole("button", { name: "Admin", exact: true }).click();
    await page.getByRole("navigation", { name: "Areas" }).getByRole("link", { name: "Usage", exact: true }).click();
    const exportButton = page.getByRole("button", { name: "Export CSV", exact: true });
    assert.equal(await exportButton.isDisabled(), true, "nothing to export before a report is shown");
    await page.getByLabel("From").fill("2026-12-01");
    await page.getByLabel("To", { exact: true }).fill("2026-12-03");
    await page.getByRole("button", { name: "Show usage", exact: true }).click();
    await page.getByRole("table").getByText("ana", { exact: true }).waitFor();
    assert.deepEqual(asked, [{ from: "2026-12-01", to: "2026-12-03", by: "user" }]);
    const [download] = await Promise.all([page.waitForEvent("download"), exportButton.click()]);
    assert.equal(download.suggestedFilename(), "usage-2026-12-01-2026-12-03-user.csv");
    assert.equal(await readFile(await download.path(), "utf8"),
      "User,Signed-in devices,Web sessions,Tokens,API keys\r\n"
      + "ana,2,1,1500,1\r\n"
      + "'=cmd|calc,0,0,7,0\r\n");
  } finally {
    await context.close();
  }
});

for (const host of ["web", "electron"]) {
  test(`#430 Admin API key mint in the ${host} renderer`, async () => {
    const page = await browser.newPage({ bypassCSP: true });
    const origin = new URL(server.resolvedUrls.local[0]).origin;
    const ids = ["admin.key.mint", "admin.key.list", "cert.list", "dashboard.summary",
      "backup.set", "forge.off", "node.user.remove", "airgap.set", "fleet.run"];
    const mintCatalogue = Object.fromEntries(ids.map(id => [id, policy.adminActions.actions[id]]));
    const fixture = syntheticKeysAdmin({ mintCatalogue });
    page.setDefaultTimeout(5000);
    const mintLabel = "Create Admin API key";
    const mintCalls = () => fixture.runCalls.filter(call => call.action === "admin.key.mint");
    try {
      const mintRequests = [];
      await stubKeysRenderer(page, origin, host, fixture, [], mintRequests);
      await page.goto(`${origin}/?admin=keys`);
      await page.getByText("ops-audit", { exact: true }).waitFor();
      const form = page.getByRole("region", { name: mintLabel });

      await page.getByLabel("Target node").selectOption(MEMBER);
      await page.getByText(`Verified node UUID: ${MEMBER}`).waitFor();
      await form.waitFor();
      const scope = form.getByLabel("Scope");
      const actions = form.getByLabel("Allowed actions");
      const options = () => actions.locator("option").allTextContents();
      assert.deepEqual(await options(), ["cert.list", "dashboard.summary"]);
      await actions.selectOption(["cert.list"]);
      await scope.selectOption("operate");
      assert.deepEqual(await actions.evaluate(el => Array.from(el.selectedOptions)), []);
      assert.deepEqual(await options(), ["backup.set", "cert.list", "dashboard.summary", "forge.off"]);
      await scope.selectOption("admin");
      assert.deepEqual(await options(), ["backup.set", "cert.list", "dashboard.summary", "forge.off", "node.user.remove"]);
      await actions.selectOption(["cert.list", "node.user.remove"]);

      await form.getByLabel("Admin key name").fill("sample-minted-key");
      const expiry = form.getByLabel("Expires after");
      await expiry.fill("91d");
      const create = form.getByRole("button", { name: mintLabel, exact: true });
      await create.click();
      await form.getByRole("alert").waitFor();
      assert.equal(await page.getByRole("dialog").count(), 0);
      assert.equal(mintCalls().length, 0);

      await expiry.fill("90d");
      await create.click();
      const confirmation = page.getByRole("dialog", { name: mintLabel });
      const confirm = confirmation.getByRole("button", { name: `${mintLabel} on Primary`, exact: true });
      assert.equal(await confirm.isDisabled(), true);
      assert.equal(mintCalls().length, 0);
      const password = confirmation.locator('input[type="password"]');
      await password.fill("wrong-proof");
      await confirm.click();
      await confirmation.getByRole("alert").getByText(/password was not accepted/).waitFor();
      assert.equal(await password.inputValue(), "");
      assert.equal(mintCalls().length, 0);
      assert.equal(mintRequests.length, 0);
      await password.fill("sample-proof");
      await confirm.click();

      const once = page.getByRole("dialog", { name: "Shown once" });
      await once.locator("output").waitFor();
      assert.equal(await once.locator("output").textContent(), fixture.MINTED_VALUE);
      assert.deepEqual(mintCalls(), [{
        node: PRIMARY, action: "admin.key.mint",
        inputs: { name: "sample-minted-key", actions: ["cert.list", "node.user.remove"], expires: "90d", scope: "admin" },
      }]);
      assert.equal(mintRequests.length, 1);
      const [mintRequest] = mintRequests;
      assert.equal(mintRequest.method, "POST");
      assert.equal(mintRequest.path, `/api/admin/v1/nodes/${PRIMARY}/admin-keys:mint`);
      assert.match(mintRequest.stepUp, /^keys-step-/);
      assert.deepEqual(mintRequest.body, {
        ...mintCalls()[0].inputs,
        confirm: { action: "admin.key.mint", nodeId: PRIMARY, target: "sample-minted-key" },
      });
      await once.getByRole("button", { name: "Close", exact: true }).click();
      assert.equal((await page.locator("body").innerText()).includes(fixture.MINTED_VALUE), false);
      await page.getByText("sample-minted-key", { exact: true }).waitFor();
      assert.equal(fixture.runCalls.at(-1).action, "cert.list");
    } finally {
      await page.close();
    }
  });
}
