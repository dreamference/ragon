import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { realRagon } from "./real-ragon";

let bin: string;
let launcher: string;

beforeEach(() => {
  bin = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-launcher-test-"));
  launcher = path.join(bin, process.platform === "win32" ? "ragon.exe" : "ragon");
  fs.writeFileSync(launcher, "", { mode: 0o700 });
  vi.stubEnv("PATH", bin);
  vi.stubEnv("RAGON_REAL_BIN", undefined);
  vi.stubEnv("RAGON_BIN", undefined);
  vi.stubEnv("RAGON_RELEASE_GATE", undefined);
  vi.stubEnv("RAGON_REQUIRE_REAL", undefined);
  vi.stubEnv("RAGON_REAL_DOCS", undefined);
});

afterEach(() => {
  vi.unstubAllEnvs();
  fs.rmSync(bin, { recursive: true, force: true });
});

it.fails("rejects a PATH launcher with no checkout build stamp (bug #5158)", () => {
  expect(realRagon()).toBeNull();
});

it("uses the explicitly selected launcher", () => {
  vi.stubEnv("RAGON_REAL_BIN", launcher);
  expect(realRagon()).toBe(launcher);
});

it("uses the named bundled launcher for tests that opt in", () => {
  vi.stubEnv("RAGON_BIN", launcher);
  expect(realRagon({ allowRagonBin: true })).toBe(launcher);
});
