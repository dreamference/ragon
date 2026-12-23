// Packaged Electron, the bundled app-server, and a disposable MCP/OAuth endpoint on loopback.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { chromium, expect, test } from "@playwright/test";
import { mode } from "./apps";
import { closeDriven, launchOverCdp, packagedApp, type DrivenApp } from "./debug-port";
import { startMcpOAuth } from "./mcp-oauth";
import { startStub } from "./real-stub";

async function openMcp(enabled: boolean, airgapped = false) {
  const model = await startStub("pong");
  const mcp = await startMcpOAuth();
  const opener = process.platform === "linux" ? fs.mkdtempSync(path.join(os.tmpdir(), "mcp-browser-")) : null;
  let app: DrivenApp | null = null;
  const close = async () => {
    await closeDriven(app);
    await Promise.all([model.close(), mcp.close()]);
    if (opener) fs.rmSync(opener, { recursive: true, force: true });
  };
  try {
    // Capture the real xdg-open invocation in this app's private PATH, then use a disposable browser.
    if (opener) fs.writeFileSync(path.join(opener, "xdg-open"), '#!/bin/sh\nprintf "%s\\n" "$1" > "$HOME/opened-mcp-url"\n', { mode: 0o700 });
    app = await launchOverCdp(packagedApp(), {
      DREAMFERENCE_VLLM_HOST: model.url,
      DREAMFERENCE_RAGON_AIRGAPPED: airgapped ? "on" : "off",
      RAGON_HIDDEN: "1",
      ...(opener ? { PATH: `${opener}${path.delimiter}${process.env.PATH ?? ""}` } : {}),
    }, 60_000, (home) => {
      const prefs = path.join(home, ".local", "share", "dev.dreamference.ragon");
      fs.mkdirSync(prefs, { recursive: true });
      fs.writeFileSync(path.join(prefs, "prefs.json"), JSON.stringify({ welcomed: true }));
      const config = path.join(home, ".ragon");
      fs.mkdirSync(config, { recursive: true });
      fs.writeFileSync(path.join(config, "config.toml"),
        `mcp_oauth_credentials_store = "file"\n${enabled ? "[features]\ndesktop_mcp_signin = true\n" : ""}${mcp.config}`);
    });

    const { page, home } = app;
    await mode(page, "Work");
    await page.getByRole("navigation", { name: "Spaces" }).getByRole("button", { name: "Customize" }).click();
    const view = page.getByRole("region", { name: "Skills and tools" });
    await view.getByRole("button", { name: "Plugins", exact: true }).first().click();
    await view.getByRole("button", { name: "MCP servers", exact: true }).click();
    const row = view.getByRole("row").filter({ has: page.getByText("fixture", { exact: true }) });
    await expect(row).toBeVisible({ timeout: 40_000 });
    return { page, home, row, mcp, close };
  } catch (error) {
    await close();
    throw error;
  }
}

test("MCP sign-in is hidden by default", async () => {
  const { page, home, row, mcp, close } = await openMcp(true);
  try {
    const signIn = row.getByRole("button", { name: "Sign in to fixture" });
    await expect(signIn).toBeVisible();

    // Keep the view mounted with sign-in visible. On returning to the MCP tab,
    // the availability reply for the default config must remove the action.
    const tabs = page.getByRole("navigation", { name: "Plugin kinds" });
    await tabs.getByRole("button", { name: "Apps", exact: true }).click();
    const config = path.join(home, ".ragon", "config.toml");
    const enabled = fs.readFileSync(config, "utf8");
    const defaults = enabled.replace(/^desktop_mcp_signin = true\r?\n/m, "");
    expect(defaults).not.toBe(enabled);
    fs.writeFileSync(config, defaults);
    await tabs.getByRole("button", { name: "MCP servers", exact: true }).click();
    await expect(row.getByRole("button", { name: "Turn off", exact: true })).toBeVisible();
    await expect(row.getByRole("button", { name: /^Sign (in|out)/ })).toHaveCount(0);
    expect(mcp.browserVisits()).toBe(0);
  } finally {
    await close();
  }
});

test("MCP sign-in opens the browser, connects the server, and signs out", async () => {
  const { page, home, row, mcp, close } = await openMcp(true);
  try {
    await row.getByRole("button", { name: "Sign in to fixture" }).click({ timeout: 12_000 });
    const link = page.getByRole("dialog", { name: "Open a link" });
    await expect(link).toBeVisible();
    await link.getByRole("button", { name: "Open in your browser" }).click();
    if (process.platform === "linux") {
      const opened = path.join(home, "opened-mcp-url");
      await expect.poll(() => fs.existsSync(opened)).toBe(true);
      const browser = await chromium.launch();
      try {
        const authorization = await browser.newPage();
        await authorization.goto(fs.readFileSync(opened, "utf8").trim());
      } finally {
        await browser.close();
      }
    }
    await expect.poll(mcp.browserVisits).toBe(1);
    await expect(row.getByText("Connected", { exact: true })).toBeVisible({ timeout: 30_000 });
    await expect(row.getByRole("button", { name: "1 tools", exact: true })).toBeVisible();
    expect(mcp.authenticatedLists()).toBeGreaterThan(0);

    const unsigned = mcp.unauthenticatedRequests();
    await row.getByRole("button", { name: "Sign out of fixture" }).click();
    await expect(row.getByRole("button", { name: "Sign in to fixture" })).toBeEnabled({ timeout: 30_000 });
    await expect(row.getByText("Connected", { exact: true })).toHaveCount(0);
    expect(mcp.unauthenticatedRequests()).toBeGreaterThan(unsigned);
  } finally {
    await close();
  }
});

test("airgapped mode refuses MCP sign-in before OAuth starts", async () => {
  const { page, row, mcp, close } = await openMcp(true, true);
  try {
    const sentence = "MCP server sign-in is unavailable while airgapped is on.";
    await expect(row).toContainText(sentence);
    await expect(row.getByRole("button", { name: "Sign in to fixture" })).toBeDisabled();
    const discovery = mcp.discovery();
    const refusal = await page.evaluate(async () => {
      try {
        await (window as unknown as { electronBridge: { sendMessageFromView(message: object): Promise<unknown> } }).electronBridge.sendMessageFromView({ type: "mcp/signin-start", name: "fixture", thread: null, cwd: null });
        return null;
      } catch (error) {
        return (error as Error).message;
      }
    });
    expect(refusal).toBe(sentence);
    expect(mcp.discovery()).toBe(discovery);
    expect(mcp.browserVisits()).toBe(0);
  } finally {
    await close();
  }
});
