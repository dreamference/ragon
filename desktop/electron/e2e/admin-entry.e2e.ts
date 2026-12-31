// Release fixture: a disposable primary with a known node id. Run the local case on the
// accounts-off node itself, the other cases against an accounts-enabled test primary.
// RAGON_GATE_ADMIN_DIR contains the test admin's user/pass for the three signed-in cases.
// The step names are read from the JSON report by .github/scripts/release_check_admin_verdict.py, which tells
// how far a case came: change them there too.
import { expect, test } from "@playwright/test";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { appVersionLine, closeDriven, confirmPrimary, credentials, expectSignedInAs, launchOverCdp, packagedApp, restartDriven, rightVersionLines, welcomed, type DrivenApp } from "./debug-port";
import { homeEnv } from "./node-bin";

const mode = process.env.RAGON_GATE_ADMIN_CASE;

test(`packaged Admin opens the primary after ${mode}`, async ({ playwright }) => {
  if (!mode || !["loopback", "restart", "cli", "company", "local"].includes(mode)) throw new Error("set RAGON_GATE_ADMIN_CASE to a supported Admin case");
  // Room for the start, the sign-in and the last checks' own limits (60 s for the button, 30 s for the primary).
  test.setTimeout(240_000);
  const nodeId = process.env.RAGON_GATE_NODE_ID;
  const node = process.env.RAGON_GATE_NODE;
  if (!nodeId || !node) throw new Error("set RAGON_GATE_NODE_ID and RAGON_GATE_NODE");
  if (mode === "loopback" && (!process.env.RAGON_GATE_APP || !process.env.RAGON_GATE_LOCAL_HOME || !process.env.RAGON_GATE_JOB_ID)) {
    throw new Error("the loopback case requires a packaged app, disposable primary home and seeded job");
  }
  const exe = packagedApp();
  await test.step("the app tells its version", () => expect(rightVersionLines(process.env.RAGON_GATE_VERSION ?? "")).toContain(appVersionLine(exe)));
  const env: Record<string, string> = { DREAMFERENCE_VLLM_HOST: node };
  const localHome = process.env.RAGON_GATE_LOCAL_HOME;
  if (mode === "local") {
    if (!localHome) throw new Error("set RAGON_GATE_LOCAL_HOME to the disposable web server's home");
    env.CODEX_HOME = path.join(localHome, ".ragon");
    expect(fs.existsSync(path.join(env.CODEX_HOME, "web", "server.json")), "local web server state").toBe(true);
  }
  const login = mode === "local" ? null : credentials(process.env.RAGON_GATE_ADMIN_DIR!);
  let app: DrivenApp | null = null;
  try {
    app = await test.step("the app has started", () => launchOverCdp(exe, env, 60_000, home => {
      welcomed(home);
      if (mode === "local" || mode === "loopback") {
        // The app runs on the node itself: over loopback HTTP the launcher knows the node by this machine's own id.
        const config = path.join(home, ".config", "dreamference");
        fs.mkdirSync(config, { recursive: true });
        const source = path.join(localHome!, ".config", "dreamference");
        expect(fs.readFileSync(path.join(source, "node-id"), "utf8").trim()).toBe(nodeId);
        for (const file of mode === "local" ? ["node-id", "config.toml"] : ["node-id"]) {
          fs.copyFileSync(path.join(source, file), path.join(config, file));
        }
      }
      if (mode === "local" || mode === "loopback") {
        const tls = path.join(".local", "share", "dreamference", "tls");
        fs.mkdirSync(path.join(home, tls), { recursive: true });
        fs.copyFileSync(path.join(localHome!, tls, "ca.pem"), path.join(home, tls, "ca.pem"));
      }
      confirmPrimary(exe, node, home, env);
      if (mode === "cli") {
        const binary = process.env.RAGON_E2E_RAGON;
        if (!binary) throw new Error("set RAGON_E2E_RAGON to the candidate CLI");
        const codex = path.join(home, ".ragon");
        fs.mkdirSync(codex, { recursive: true });
        const result = spawnSync(binary, ["login", "--username", login!.user, "--password-stdin"], {
          cwd: home, env: { PATH: process.env.PATH, ...homeEnv(home), ...env, CODEX_HOME: codex, XDG_CONFIG_HOME: path.join(home, ".config") },
          input: login!.password + "\n", stdio: ["pipe", "ignore", "ignore"], timeout: 60_000,
        });
        expect(result.status, "candidate CLI sign-in").toBe(0);
      }
    }));
    if (mode === "restart" || mode === "loopback") {
      await app.page.locator("#account-username").fill(login!.user);
      await app.page.locator("#account-password").fill(login!.password);
      await app.page.locator(".account-gate button[type=submit]").click();
      await expectSignedInAs(app.page, login!.user);
      if (mode === "restart") app = await restartDriven(app, exe, env);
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
        // The first press checks who asks, the second one allows it.
        await approval.locator("#do-approve").click();
        await expect(approval.locator("#request-info")).not.toBeEmpty();
        await Promise.all([
          approval.waitForResponse(response => new URL(response.url()).pathname === "/api/admin/v1/access/device-approvals" && response.status() === 200),
          approval.locator("#do-approve").click(),
        ]);
      } finally {
        await browser.close();
      }
    }
    const page = app.page;
    if (login) {
      await test.step("the person is signed in", () => expectSignedInAs(page, login.user));
    } else {
      // The app knows its account state: the node answers and has accounts off, so no sign-in is asked.
      await test.step("the account state is shown", async () => {
        await expect.poll(() => page.evaluate(async () => {
          const bridge = (window as unknown as { electronBridge: { sendMessageFromView(message: unknown): Promise<unknown> } }).electronBridge;
          const { reachable, accounts, signedIn } = await bridge.sendMessageFromView({ type: "account/state" }) as Record<string, unknown>;
          return { reachable, accounts, signedIn };
        }), { timeout: 30_000 }).toEqual({ reachable: true, accounts: false, signedIn: false });
        await expect(page.getByRole("button", { name: "Account", exact: true })).toBeVisible();
        await expect(page.locator(".account-gate")).toHaveCount(0);
      });
    }
    const admin = page.getByRole("button", { name: "Admin", exact: true });
    await test.step("the Admin button is there", () => expect(admin).toBeVisible({ timeout: 60_000 }));
    await test.step("Admin is pressed", () => admin.click());
    // Admin's grant is kept in memory only: after a restart, a CLI sign-in or a company sign-in the page asks for the password once.
    if (mode === "restart" || mode === "cli" || mode === "company") {
      const password = app.page.locator('[data-admin-control="admin-password"]');
      const submit = app.page.locator('[data-admin-control="admin-password-submit"]');
      await password.fill(`${login!.password}-wrong`);
      await submit.click();
      await expect(app.page.locator('[data-admin-control="admin-password-error"]')).toHaveText("The password was not accepted.");
      await password.fill(login!.password);
      await submit.click();
    }
    if (mode === "local") {
      // A node without accounts: the app does not ask the primary, it says where Admin is opened (#845).
      await test.step("Admin says it is opened in the browser on the node", async () => {
        await expect(page.locator('[data-admin-state="browser-only"]')).toHaveText("Admin of this node is opened in the browser on the node itself.", { timeout: 30_000 });
        await expect(page.getByText("Primary unreachable")).toHaveCount(0);
        await expect(page.locator('[data-admin-control="target-node"]')).toHaveCount(0);
      });
      return;
    }
    await test.step("Admin shows the primary", () => expect(page.locator('[data-admin-control="target-node"]')).toHaveValue(nodeId, { timeout: 30_000 }));
    if (mode === "loopback") {
      // These selectors name the disposable primary and its actual job. A shell that opens
      // Admin with empty data, or one that reaches a different primary, cannot pass.
      await app.page.getByRole("button", { name: "Cards", exact: true }).click({ timeout: 30_000 });
      await expect(app.page.locator(`.admin-node-card[data-node="${nodeId}"]`)).toBeVisible({ timeout: 30_000 });
      await app.page.locator(".admin-fleet-tiles").getByRole("button", { name: "Open Jobs", exact: true }).click();
      const job = app.page.locator(`[data-admin-control="jobs-table"] [data-job-id="${process.env.RAGON_GATE_JOB_ID}"]`);
      await expect(job).toBeVisible({ timeout: 30_000 });
      await expect(job).toHaveAttribute("data-job-state", "done");
    }
  } finally {
    await closeDriven(app);
  }
});
