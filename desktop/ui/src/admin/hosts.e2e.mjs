// Run with node --test src/admin/hosts.e2e.mjs from desktop/ui, with both UI and
// Electron development dependencies installed. Only the renderer runs.
import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createRequire } from "node:module";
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
    page.setDefaultTimeout(8000);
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
        window.electronBridge = { async sendMessageFromView(message) {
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
      // Vite transforms the renderer graph on the first cold navigation.
      await page.goto(origin, { timeout: 30_000 });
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
      await button("Models").click();
      await button("Inspect main model").click();
      await page.getByText("Quantization", { exact: true }).waitFor();
      await page.getByText("NVFP4", { exact: true }).waitFor();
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
      await page.getByText("Show command").click();
      await page.getByText("ragon-admin server stop --port 9000").waitFor();
      await button("Stop server").click();
      await dialog.getByText("Stop the model server on port 9000 on Primary. Running sessions will end.").waitFor();
      const box = await dialog.boundingBox();
      assert.equal(box.width, 390);
      assert.equal(box.height, 800);
      await dialog.getByRole("button", { name: "Stop server on Primary" }).click();
      await dialog.getByText("Stopping the sample server.").waitFor();
      await button("Cancel job").click();
      await button("Areas").click();
      await button("Jobs").click();
      await button("Stop server · Cancelled").waitFor();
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
