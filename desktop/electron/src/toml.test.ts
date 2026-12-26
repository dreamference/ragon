// The engine reads past the byte order mark an editor on Windows may put first, so every desktop
// reader of a TOML file does too (ragon-tracker#1225).
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import switchTable from "../../../ragon-rs/automations-sched/tests/fixtures/automation_switch.json";
import { configuredGate } from "./admin-connection";
import { allowedByRequirements, automationsEnabledByRequirements, requirementsFault, requirementsNotice, featureInFile, ideVersionCheckEnabled } from "./ask";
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
import { parseToml } from "./toml";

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

// The Rust and Python readers run the same cases (ragon-rs/desk/tests/toml_vectors.rs and
// tests/test_toml_reader.py), so the app accepts and refuses what they do (ragon-tracker#2817).
type Case = { name: string; toml: string; values?: unknown };
const vectors: { valid: Case[]; invalid: Case[] } = JSON.parse(
  fs.readFileSync(path.join(__dirname, "../../../ragon-rs/vectors/toml-1-1.json"), "utf8"),
);

/** The value as the case file writes it: a date or a time is its text, with seconds. */
function plain(value: unknown): unknown {
  if (value instanceof Date) return value.toISOString().replace(/\.000$/, "");
  if (Array.isArray(value)) return value.map(plain);
  if (typeof value !== "object" || value === null) return value;
  return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, plain(item)]));
}

describe("the TOML cases every part of Ragon reads alike", () => {
  it.each(vectors.valid)("reads: $name", ({ toml, values }) => {
    expect(plain(parseToml(toml))).toEqual(values);
  });

  it.each(vectors.invalid)("refuses: $name", ({ toml }) => {
    expect(() => parseToml(toml)).toThrow();
  });
});

describe("the administrator's automation switch (#2656)", () => {
  it("reads every case of the table the scheduler is held to", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-switch-"));
    try {
      const file = path.join(home, "requirements.toml");
      // win32 with an empty ProgramData folder: the machine's own file of the test box is not read.
      const off = () => !automationsEnabledByRequirements(home, "win32", path.join(home, "none"));
      expect(off(), "no file").toBe(false);
      for (const [content, refused] of [...switchTable.files, ...switchTable.bytes]) {
        fs.writeFileSync(file, typeof content === "string" ? content : Buffer.from(content as number[]));
        expect(off(), String(content)).toBe(refused);
      }
      fs.rmSync(file);
      fs.mkdirSync(file);
      expect(off(), "a folder in place of the file").toBe(true);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });
});

describe("a requirements file that is there and cannot be read", () => {
  it.each<[string, string | Buffer]>([
    ["bad TOML", "[features\n"],
    ["a table of another type", "feature_requirements = []\n"],
    ["bytes that are not text", Buffer.from([0xff, 0x0a])],
    ["a list of another type", "allowed_approval_policies = 1\n"],
  ])("keeps what it can restrict off, and says why (%s)", (_name, content) => {
    const file = path.join(home, "requirements.toml");
    fs.writeFileSync(file, content);
    expect(automationsEnabledByRequirements(home, "linux")).toBe(false);
    expect(allowedByRequirements(home, "ide_dev_containers", "linux")).toBe(false);
    expect(requirementsFault(home, "linux")?.file).toBe(file);
    expect(requirementsNotice(home, "linux")?.detail).toContain(file);
  });

  it("is also one that is a folder", () => {
    fs.mkdirSync(path.join(home, "requirements.toml"));
    expect(automationsEnabledByRequirements(home, "linux")).toBe(false);
  });

  it("restricts nothing where there is no file, and any value but true restricts", () => {
    expect(requirementsNotice(home, "linux")).toBeNull();
    expect(automationsEnabledByRequirements(home, "linux")).toBe(true);
    write("requirements.toml", '[features]\nx = 1\n[feature_requirements]\nin_app_local_automation = "no"\n');
    expect(requirementsFault(home, "linux")).toBeNull();
    expect(automationsEnabledByRequirements(home, "linux")).toBe(false);
  });
});
