import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, test } from "vitest";
import { sessionCompatibility, versionCheckEnabled } from "./session";

let dir: string;
beforeEach(() => {
  dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ix5-session-"));
});
afterEach(() => fs.rmSync(dir, { recursive: true, force: true }));

describe("versionCheckEnabled", () => {
  test("reads [features] ide_version_check from the home's config.toml, off unless true", () => {
    const env = { CODEX_HOME: dir };
    expect(versionCheckEnabled(env)).toBe(false);
    fs.writeFileSync(path.join(dir, "config.toml"), "[features]\nide_version_check = true\n");
    expect(versionCheckEnabled(env)).toBe(true);
    fs.writeFileSync(path.join(dir, "config.toml"), "ide_version_check = true\n");
    expect(versionCheckEnabled(env)).toBe(false);
    expect(versionCheckEnabled({})).toBe(false);
  });
});

// The stand-in is a shell script; Windows' `.cmd` wrapping is `command`'s, tested with the desktop's.
describe.skipIf(process.platform === "win32")("sessionCompatibility", () => {
  const ragon = (body: string): string => {
    const file = path.join(dir, "ragon");
    fs.writeFileSync(file, `#!/bin/sh\n${body}\n`, { mode: 0o755 });
    return file;
  };

  test("judges what the selected executable prints for --version", async () => {
    const file = ragon('[ "$1" = --version ] && echo "ragon 0.9.12"');
    expect(await sessionCompatibility(file, process.env, "0.9.12")).toEqual({ level: "ok", message: null });
    expect((await sessionCompatibility(file, process.env, "0.9.13")).level).toBe("warn");
    expect((await sessionCompatibility(ragon("echo ragon 0.9.2"), process.env, "0.9.12")).level).toBe("refuse");
  });

  test("refuses when the executable fails", async () => {
    const result = await sessionCompatibility(ragon("echo ragon 0.9.12; exit 1"), process.env, "0.9.12");
    expect(result).toMatchObject({ level: "refuse" });
    expect(result.message).toContain("version check");
  });
});
