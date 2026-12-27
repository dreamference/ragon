// Unit tests for packaged-app fixtures and disk-restore verification.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";

import { packagedRagon } from "../e2e/real-app-session";
import { assertDiskRestored, packagedRealApp } from "./real-ragon";

const tempDirs: string[] = [];

function makeTempDir(): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-real-pkg-"));
  tempDirs.push(dir);
  return dir;
}

afterEach(() => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()!;
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

describe("packagedRealApp", () => {
  it("returns RAGON_GATE_APP when named and present on disk", () => {
    const root = makeTempDir();
    const customExe = path.join(root, "custom-Ragon");
    fs.writeFileSync(customExe, "");
    expect(packagedRealApp(root, { RAGON_GATE_APP: customExe })).toBe(customExe);
  });

  it("discovers packaged executables under out/ across Linux, macOS and Windows", () => {
    const linuxRoot = makeTempDir();
    const linuxExe = path.join(linuxRoot, "out", "Ragon-linux-arm64", "Ragon");
    fs.mkdirSync(path.dirname(linuxExe), { recursive: true });
    fs.writeFileSync(linuxExe, "");
    expect(packagedRealApp(linuxRoot, {})).toBe(linuxExe);

    const macRoot = makeTempDir();
    const macExe = path.join(macRoot, "out", "Ragon-darwin-arm64", "Ragon.app", "Contents", "MacOS", "Ragon");
    fs.mkdirSync(path.dirname(macExe), { recursive: true });
    fs.writeFileSync(macExe, "");
    expect(packagedRealApp(macRoot, {})).toBe(macExe);

    const winRoot = makeTempDir();
    const winExe = path.join(winRoot, "out", "Ragon-win32-x64", "Ragon.exe");
    fs.mkdirSync(path.dirname(winExe), { recursive: true });
    fs.writeFileSync(winExe, "");
    expect(packagedRealApp(winRoot, {})).toBe(winExe);
  });

  it("returns null when absent unless RAGON_REQUIRE_REAL=1 demands a failure", () => {
    const empty = makeTempDir();
    expect(packagedRealApp(empty, {})).toBeNull();
    expect(() => packagedRealApp(empty, { RAGON_REQUIRE_REAL: "1" })).toThrow(/RAGON_REQUIRE_REAL=1/);
  });
});

describe("packagedRagon", () => {
  it.each([
    ["darwin", ["Ragon.app", "Contents", "MacOS", "Ragon"], ["Ragon.app", "Contents", "Resources", "ragon"]],
    ["linux", ["Ragon-linux-arm64", "Ragon"], ["Ragon-linux-arm64", "resources", "ragon"]],
    ["win32", ["Ragon-win32-x64", "Ragon.exe"], ["Ragon-win32-x64", "resources", "ragon.exe"]],
  ] as const)("locates the bundled launcher on %s", (platform, app, launcher) => {
    const root = makeTempDir();
    expect(packagedRagon(path.join(root, ...app), platform)).toBe(path.join(root, ...launcher));
  });
});

describe("assertDiskRestored", () => {
  it("passes when the file content on disk matches the pre-turn baseline and fails when Revert does nothing", () => {
    const root = makeTempDir();
    const notes = path.join(root, "notes.txt");
    const baseline = "alpha line\nbeta line\n";
    fs.writeFileSync(notes, "alpha line\nedited by model\n");

    expect(() => assertDiskRestored(notes, baseline)).toThrow(/Revert did not restore/);

    fs.writeFileSync(notes, baseline);
    expect(() => assertDiskRestored(notes, baseline)).not.toThrow();

    fs.rmSync(notes);
    expect(() => assertDiskRestored(notes, baseline)).toThrow(/Revert did not restore/);
  });
});
