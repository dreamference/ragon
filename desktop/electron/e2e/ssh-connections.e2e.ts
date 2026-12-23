import fs from "node:fs";
import path from "node:path";
import { expect, test, type Page } from "@playwright/test";
import { closeLeftovers } from "./apps";
import { open, readPrefs } from "./backlog-session";

const sshConfig = [
  "Include config.d/*",
  "Host *.example.invalid !ignored",
  "    HostName wildcard.example.invalid",
  "Host *",
  "    User fixture",
  "    Port 2222",
  "",
].join("\n");

function prepare(home: string, enabled?: boolean): void {
  const sshDir = path.join(home, ".ssh");
  fs.mkdirSync(path.join(sshDir, "config.d"), { recursive: true });
  fs.writeFileSync(path.join(sshDir, "config"), sshConfig, { mode: 0o600 });
  fs.writeFileSync(path.join(sshDir, "config.d", "projects"), "Host fixture-project\n    HostName project.example.invalid\n", { mode: 0o600 });
  if (enabled === undefined) return;
  const agentDir = path.join(home, ".ragon");
  fs.writeFileSync(path.join(agentDir, "config.toml"), `[features]\nremote_sessions = ${enabled}\n`);
}

const navigation = (page: Page) => page.getByRole("navigation", { name: "Settings pages" });
const connections = (page: Page) => navigation(page).getByRole("button", { name: "Connections", exact: true }).click();

test.afterEach(closeLeftovers);

test("SSH switch on resolves concrete aliases and remembers enable and remove", async () => {
  const { page, home, close } = await open({ prepare: (home) => prepare(home, true) });
  try {
    await page.keyboard.press("ControlOrMeta+,");
    await connections(page);
    const ssh = page.getByRole("group", { name: "SSH", exact: true });
    const aliases = ssh.getByRole("rowheader");
    await expect(aliases).toHaveText(["fixture-project"]);
    const row = ssh.getByRole("row", { name: /fixture-project/ });
    await expect(row).toContainText("fixture@project.example.invalid · Port 2222");

    await row.getByRole("button", { name: "Enable", exact: true }).click();
    await expect(row.getByRole("button", { name: "Enabled", exact: true })).toBeDisabled();
    expect(readPrefs(home).sshConnections).toEqual({ "fixture-project": "enabled" });
    await navigation(page).getByRole("button", { name: "General", exact: true }).click();
    await connections(page);
    await expect(row.getByRole("button", { name: "Enabled", exact: true })).toBeDisabled();

    await row.getByRole("button", { name: "Remove", exact: true }).click();
    await expect(aliases).toHaveCount(0);
    expect(readPrefs(home).sshConnections).toEqual({ "fixture-project": "removed" });
    await navigation(page).getByRole("button", { name: "General", exact: true }).click();
    await connections(page);
    await expect(ssh.getByText("No OpenSSH aliases.")).toBeVisible();
    // A removed host is offered again, and comes back not enabled.
    await ssh.getByRole("button", { name: "Show fixture-project again", exact: true }).click();
    await expect(aliases).toHaveText(["fixture-project"]);
    await expect(row).toContainText("fixture@project.example.invalid · Port 2222");
    await expect(row.getByRole("button", { name: "Enable", exact: true })).toBeEnabled();
    expect(readPrefs(home).sshConnections).toEqual({});
    expect(fs.readFileSync(path.join(home, ".ssh", "config"), "utf8")).toBe(sshConfig);
    expect(fs.readFileSync(path.join(home, ".ssh", "config.d", "projects"), "utf8"))
      .toBe("Host fixture-project\n    HostName project.example.invalid\n");
    fs.appendFileSync(path.join(home, ".ssh", "config.d", "projects"), "Match exec=true\n    Port 3333\n");
    const refused = await page.evaluate(async () => {
      try {
        const { electronBridge } = window as unknown as {
          electronBridge: { sendMessageFromView: (message: object) => Promise<unknown> };
        };
        await electronBridge.sendMessageFromView({ type: "ssh/list" });
        return null;
      } catch (error) {
        return String(error);
      }
    });
    expect(refused).toContain("SSH discovery cannot evaluate a Match exec rule.");
  } finally {
    await close();
  }
});

test("SSH switch off preserves Connections and denies discovery and updates", async () => {
  for (const enabled of [false, undefined]) {
    const { page, close } = await open({ prepare: (home) => prepare(home, enabled) });
    try {
      await page.keyboard.press("ControlOrMeta+,");
      await connections(page);
      await expect(page.getByRole("group", { name: "Pairing and remote access" })).toBeVisible();
      const result = await page.evaluate(async () => {
        const { electronBridge } = window as unknown as {
          electronBridge: { sendMessageFromView: (message: object) => Promise<unknown> };
        };
        return {
          list: await electronBridge.sendMessageFromView({ type: "ssh/list" }),
          update: await electronBridge.sendMessageFromView({ type: "ssh/update", alias: "fixture-project", choice: "enabled" })
            .catch((error: unknown) => String(error)),
        };
      });
      expect(result.list).toBeNull();
      expect(result.update).toContain("Remote sessions are switched off.");
      await expect(page.getByRole("group", { name: "SSH", exact: true })).toHaveCount(0);
    } finally {
      await close();
    }
  }
});
