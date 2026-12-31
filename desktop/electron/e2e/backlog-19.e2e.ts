// The parity backlog's B19 end to end (specs/DREAMFERENCE_RAGON_DESKTOP.md §16): the Codex app's other links.
// Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- backlog-19
import fs from "node:fs";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { closeLeftovers } from "./apps";
import { appServers, main, open, prefsFile, readPrefs } from "./backlog-session";
import { projectFolders, received, runs } from "./stand-in";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

const link = (app: import("@playwright/test").ElectronApplication, url: string) =>
  app.evaluate(({ app: electronApp }, url) => {
    electronApp.emit("second-instance", {}, ["ragon-app", url], "/", { argv: [url] });
  }, url);

test("B19: the Codex app's other links: a new thread with its words and folder, a Settings page, Scheduled, a plugin", async () => {
  const { app, page, home, close } = await open();
  try {
    const fetcher = projectFolders(home).fetcher;
    await link(app, `ragon://threads/new?prompt=${encodeURIComponent("Bump the retry limit")}&path=${encodeURIComponent(fetcher)}`);
    await expect(page.locator(".composer textarea")).toHaveValue("Bump the retry limit");
    await expect(page.getByRole("button", { name: "fetcher", exact: true })).toBeVisible();
    // A folder that is not there is not replaced by the one named before: the words come, the chat waits for a choice (#3874).
    await link(app, `ragon://new?path=${encodeURIComponent(fetcher + "-gone")}&prompt=x`);
    await expect(page.locator(".composer textarea")).toHaveValue("x");
    await expect(page.getByText(`The folder the link names is not there: ${fetcher}-gone.`)).toBeVisible();
    await expect(page.getByRole("button", { name: "Choose project", exact: true })).toBeVisible();
    await link(app, "ragon://settings/notifications");
    const settings = page.getByRole("region", { name: "Settings" });
    await expect(settings.getByRole("group", { name: "On this computer" })).toBeVisible();
    await page.keyboard.press("Escape");
    await link(app, "ragon://automations");
    await expect(page.getByRole("region", { name: "Scheduled" })).toBeVisible();
    await page.keyboard.press("Escape");
    await link(app, "ragon://plugins/lint@team");
    const tools = page.getByRole("region", { name: "Skills and tools" });
    await expect(tools.locator(".plugin-card.focused")).toContainText("lint");
    expect(appServers(home)).toBe(1);
  } finally {
    await close();
  }
});

const connections = "ragon://settings/connections";
const connectionLinks = [
  [`${connections}/computer`, "Computer"],
  [`${connections}/devices`, "Devices"],
  [`${connections}/ssh`, "SSH"],
] as const;
const sshAddLink = `${connections}/ssh/add?name=fixture%2Dalias`;
const remoteSessionsConfig = (home: string) => path.join(home, ".ragon", "config.toml");

test("#871 opens connection panes and previews an SSH alias without granting access", async () => {
  const config = "[features]\nremote_sessions = true\n";
  const { app, page, home, close } = await open({
    prepare: (home) => {
      fs.writeFileSync(remoteSessionsConfig(home), config);
      fs.mkdirSync(path.join(home, ".ssh"), { mode: 0o700 });
      fs.writeFileSync(path.join(home, ".ssh", "config"), "Host fixture-alias\n    HostName host.example.invalid\n", { mode: 0o600 });
    },
  });
  const settings = page.getByRole("region", { name: "Settings" });
  const panes = settings.getByRole("navigation", { name: "Connection panes" });
  const dialog = page.getByRole("dialog", { name: "Add SSH connection" });
  const firstRun = runs(home).length;
  const firstRequest = received(home).length;
  try {
    await link(app, connectionLinks[0][0]);
    await expect(panes.getByRole("button", { name: "Computer" })).toHaveAttribute("aria-current", "page");
    await expect(settings.getByRole("heading", { name: "Nodes", exact: true })).toBeVisible();
    await expect(settings.getByRole("group", { name: "Pairing and remote access" })).toHaveCount(0);

    await link(app, connectionLinks[1][0]);
    await expect(panes.getByRole("button", { name: "Devices" })).toHaveAttribute("aria-current", "page");
    await expect(settings.getByRole("group", { name: "Pairing and remote access" })).toBeVisible();
    await expect(settings.getByRole("heading", { name: "Nodes", exact: true })).toHaveCount(0);

    await link(app, connectionLinks[2][0]);
    await expect(panes.getByRole("button", { name: "SSH" })).toHaveAttribute("aria-current", "page");
    await expect(settings.getByRole("rowheader", { name: "fixture-alias" })).toBeVisible();
    await expect(dialog).toHaveCount(0);

    await link(app, sshAddLink);
    await expect(dialog.getByRole("textbox", { name: "SSH alias" })).toHaveValue("fixture-alias");
    await expect(dialog.getByRole("button")).toHaveCount(1);
    await dialog.getByRole("button", { name: "Close" }).click();
    await expect(dialog).toHaveCount(0);
    await expect(panes.getByRole("button", { name: "SSH" })).toHaveAttribute("aria-current", "page");

    // The link named a host of the list: it is still not enabled, and nothing was remembered.
    await expect(settings.getByRole("button", { name: "Enable", exact: true })).toBeEnabled();
    expect(fs.existsSync(prefsFile(home)) ? readPrefs(home).sshConnections : undefined).toBeUndefined();
    expect(fs.readFileSync(remoteSessionsConfig(home), "utf8")).toBe(config);
    const connectionCommands = runs(home).slice(firstRun).filter(([command]) => ["node", "web", "ssh"].includes(command));
    for (const [command, subcommand] of connectionCommands) {
      expect(["node list", "web devices"]).toContain(`${command} ${subcommand}`);
    }
    // The Devices pane reads whether remote control is on (#872); a read grants nothing.
    const writes = received(home).slice(firstRequest).filter(({ method }) =>
      method !== "remoteControl/status/read" && /^(remoteControl|environment|command|process)\/|^config\/(value|batchWrite)/.test(method ?? ""),
    );
    expect(writes).toEqual([]);
  } finally {
    await close();
  }
});

test("#871 keeps connection links on General with the switch omitted or off", async () => {
  const { app, page, home, close } = await open();
  const settings = page.getByRole("region", { name: "Settings" });
  try {
    for (const config of [undefined, "[features]\nremote_sessions = false\n"]) {
      if (config) fs.writeFileSync(remoteSessionsConfig(home), config);
      for (const url of [...connectionLinks.map(([url]) => url), sshAddLink]) {
        await link(app, url);
        await expect(settings.getByRole("heading", { name: "General", exact: true })).toBeVisible();
        await expect(settings.getByRole("navigation", { name: "Connection panes" })).toHaveCount(0);
        await expect(page.getByRole("dialog", { name: "Add SSH connection" })).toHaveCount(0);
        await page.keyboard.press("Escape");
        await expect(settings).toHaveCount(0);
      }
    }
  } finally {
    await close();
  }
});
