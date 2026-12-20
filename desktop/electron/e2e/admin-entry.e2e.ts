// Release fixture: a disposable primary with a known node id. Run the local case on the
// accounts-off node itself, the other cases against an accounts-enabled test primary.
// RAGON_GATE_ADMIN_DIR contains the test admin's user/pass for the three signed-in cases.
import { expect, test } from "@playwright/test";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { appVersionLine, closeDriven, credentials, launchOverCdp, packagedApp, restartDriven, type DrivenApp } from "./debug-port";
import { homeEnv } from "./node-bin";

const mode = process.env.RAGON_GATE_ADMIN_CASE;
test.skip(!mode, "requires the release gate's disposable Admin node");

test(`packaged Admin opens the primary after ${mode}`, async ({ playwright }) => {
  if (!["restart", "cli", "company", "local"].includes(mode!)) throw new Error("unknown Admin gate case");
  test.setTimeout(180_000);
  const nodeId = process.env.RAGON_GATE_NODE_ID;
  const node = process.env.RAGON_GATE_NODE;
  if (!nodeId || !node) throw new Error("set RAGON_GATE_NODE_ID and RAGON_GATE_NODE");
  const exe = packagedApp();
  expect(appVersionLine(exe)).toBe(`Ragon ${process.env.RAGON_GATE_VERSION}`);
  const env = { RAGON_NODE: node, DREAMFERENCE_VLLM_HOST: node };
  const login = mode === "local" ? null : credentials(process.env.RAGON_GATE_ADMIN_DIR!);
  let app: DrivenApp | null = null;
  try {
    app = await launchOverCdp(exe, env, 60_000, home => {
      if (mode === "local") {
        const config = path.join(home, ".config", "dreamference");
        fs.mkdirSync(config, { recursive: true });
        fs.writeFileSync(path.join(config, "node-id"), nodeId + "\n");
      }
      if (mode === "cli") {
        const binary = process.env.RAGON_E2E_RAGON;
        if (!binary) throw new Error("set RAGON_E2E_RAGON to the candidate CLI");
        const codex = path.join(home, ".ragon");
        fs.mkdirSync(codex, { recursive: true });
        const result = spawnSync(binary, ["login", "--username", login!.user, "--password-stdin"], {
          cwd: home, env: { ...process.env, ...homeEnv(home), ...env, CODEX_HOME: codex },
          input: login!.password + "\n", stdio: ["pipe", "ignore", "ignore"], timeout: 60_000,
        });
        expect(result.status, "candidate CLI sign-in").toBe(0);
      }
    });
    if (mode === "restart") {
      await app.page.locator("#account-username").fill(login!.user);
      await app.page.locator("#account-password").fill(login!.password);
      await app.page.locator(".account-gate button[type=submit]").click();
      await expect(app.page.locator(".account-chip .account-name")).toHaveText(login!.user);
      app = await restartDriven(app, exe, env);
    }
    if (mode === "company") {
      await app.page.getByRole("button", { name: "Sign in with company account" }).click();
      const status = app.page.locator(".account-code");
      await expect(status).toBeVisible();
      const code = (await status.innerText()).match(/\b[A-Z0-9]{4}-?[A-Z0-9]{4}\b/)?.[0];
      if (!code) throw new Error("the app did not show a device code");
      const web = process.env.RAGON_GATE_WEB;
      if (!web) throw new Error("set RAGON_GATE_WEB to the primary's trusted HTTPS origin");
      const browser = await playwright.chromium.launch();
      const approval = await browser.newPage();
      try {
        await approval.goto(new URL("/device", web).href);
        await approval.locator("#username").fill(login!.user);
        await approval.locator("#password").fill(login!.password);
        await approval.locator("#do-signin").click();
        await approval.locator("#user-code").fill(code);
        await Promise.all([
          approval.waitForResponse(response => new URL(response.url()).pathname === "/api/auth/device" && response.status() === 200),
          approval.locator("#do-approve").click(),
        ]);
      } finally {
        await browser.close();
      }
    }
    if (login) await expect(app.page.locator(".account-chip .account-name")).toHaveText(login.user, { timeout: 60_000 });
    await app.page.getByRole("button", { name: "Admin", exact: true }).click();
    await expect(app.page.locator('[data-admin-control="target-node"]')).toHaveValue(nodeId, { timeout: 30_000 });
  } finally {
    await closeDriven(app);
  }
});
