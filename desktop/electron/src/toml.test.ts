// The engine reads past the byte order mark an editor on Windows may put first, so every desktop
// reader of a TOML file does too (ragon-tracker#1225).
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { configuredGate } from "./admin-connection";
import { automationsEnabledByRequirements, featureInFile, ideVersionCheckEnabled } from "./ask";
import { scheduledViewEnabled } from "./automations";
import { approvalReviewConfig, remoteSessionsEnabled as bridgeRemoteSessions } from "./bridge";
import { readConfig as readCloudConfig } from "./cloud-tasks";
import { readEnvironment } from "./environments";
import { desktopFileEdit } from "./file-edit";
import { enabled as handoffEnabled } from "./handoff";
import { McpSignin } from "./mcp-signin";
import { remoteSessionsEnabled } from "./remote-sessions";
import { updateNoticeEnabled } from "./server";
import { sshProjectsEnabled } from "./ssh-project";
import { readConfig as readSyncConfig } from "./sync-host";
import { telemetryOn } from "./telemetry";

let home: string;

beforeEach(() => {
  home = fs.mkdtempSync(path.join(os.tmpdir(), "toml-bom-"));
});

afterEach(() => {
  fs.rmSync(home, { recursive: true, force: true });
});

/** Writes `text` under the home with a byte order mark before it, and gives the file's path. */
function write(name: string, text: string): string {
  const file = path.join(home, name);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `\uFEFF${text}`);
  return file;
}

describe("a config file that starts with a byte order mark", () => {
  it.each<[string, string, () => unknown]>([
    ["remote sessions", "remote_sessions", () => remoteSessionsEnabled(home)],
    ["the bridge's remote sessions", "remote_sessions", () => bridgeRemoteSessions(home)],
    ["approval review", "approve_for_me", () => approvalReviewConfig(home)],
    ["file editing", "desktop_file_edit", () => desktopFileEdit(path.join(home, "config.toml"))],
    ["one feature of a file", "any", () => featureInFile(path.join(home, "config.toml"), "any")],
    ["the editor's version check", "ide_version_check", () => ideVersionCheckEnabled(home)],
    ["telemetry", "telemetry", () => telemetryOn(home)],
    ["ssh projects", "remote_sessions", () => sshProjectsEnabled(home)],
    ["handoff", "remote_sessions", () => handoffEnabled(home)],
    ["the scheduled view", "scheduled_view", () => scheduledViewEnabled(home)],
    ["the update notice", "desktop_update_notice", () => updateNoticeEnabled(home)],
    ["MCP sign-in", "desktop_mcp_signin", () => new McpSignin(() => home, () => null, undefined as never, undefined as never, undefined as never).enabled()],
  ])("switches %s on", async (_name, feature, read) => {
    write("config.toml", `[features]\n${feature} = true\n`);
    expect(await read()).toBe(true);
  });

  it("still lets requirements switch automations off", () => {
    write("requirements.toml", "[features]\nin_app_local_automation = false\n");
    expect(automationsEnabledByRequirements(home, "linux")).toBe(false);
  });

  it("still names the gate", () => {
    write("config.toml", 'chatgpt_base_url = "https://primary.example:8000/backend-api/"\n');
    expect(configuredGate(home)).toBe("https://primary.example:8000");
  });

  it("is still read for cloud tasks", () => {
    write("config.toml", 'chatgpt_base_url = "https://primary.example/backend-api/"\n');
    expect(readCloudConfig(home)).toEqual({ chatgpt_base_url: "https://primary.example/backend-api/" });
  });

  it("is still an environment", () => {
    expect(readEnvironment('\uFEFFname = "Checkout"\n', ".codex/environments/a.toml", "linux").name).toBe("Checkout");
  });

  it("still keeps folders out of sync", () => {
    write("sync/device.toml", 'device = "dev-laptop"\nsecret = "s3cret"\n');
    fs.writeFileSync(path.join(home, "sync", "agent-status.json"), JSON.stringify({ hub: "http://127.0.0.1:8123" }));
    write(".config/dreamference/config.toml", '[sync]\nexclude = ["~/private"]\n');
    const config = readSyncConfig({ CODEX_HOME: home, HOME: home, USERPROFILE: home }, "linux");
    expect(config?.exclude).toEqual([path.join(home, "private")]);
  });
});
