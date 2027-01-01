import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { realRagon } from "./real-ragon";

// The real lookup, with a fixed build key: a copied source has no Git directory to tell its own.
vi.mock(import("../../ui/src/admin/liveRagon"), async (original) => {
  const real = await original();
  return { ...real, findRagon: (env) => real.findRagon(env, () => "this-checkout") };
});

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

it("rejects a PATH launcher with no checkout build stamp (bug #5158)", () => {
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

/** Puts a launcher built from this checkout on PATH, as the installer lays it out. */
function builtHere(): string {
  const program = path.join(bin, "bin", path.basename(launcher));
  fs.mkdirSync(path.dirname(program));
  fs.writeFileSync(program, "", { mode: 0o700 });
  fs.writeFileSync(path.join(bin, "build-key"), "this-checkout\n");
  vi.stubEnv("PATH", path.dirname(program));
  return program;
}

it("takes the PATH launcher built from this checkout", () => {
  const program = builtHere();
  expect(realRagon()).toBe(program);
});

// On Windows any case reads the variable, and a copy of the environment holds only the name it is stored by.
it.fails("takes it also where Windows stores the variable as Path (bug #5158)", () => {
  const program = builtHere();
  const own = process.env;
  const { PATH, ...rest } = own;
  process.env = new Proxy({ ...rest, Path: PATH } as NodeJS.ProcessEnv, {
    get: (all, name) => Reflect.get(all, name === "PATH" ? "Path" : name),
  });
  try {
    expect(realRagon()).toBe(program);
  } finally {
    process.env = own;
  }
});

// Run scripts copy desktop/electron and desktop/shared alone: an import from elsewhere stops their test files from loading.
it.fails("loads from desktop/electron and desktop/shared alone (bug #5158)", () => {
  const desktop = path.resolve(__dirname, "../..");
  const files = [path.join(__dirname, "real-ragon.ts")];
  for (const file of files) {
    for (const [, name] of fs.readFileSync(file, "utf8").matchAll(/from "(\.[^"]+)"/g)) {
      const next = `${path.resolve(path.dirname(file), name)}.ts`;
      if (!files.includes(next)) files.push(next);
    }
  }
  const folders = new Set(files.map((file) => path.relative(desktop, file).split(path.sep)[0]));
  expect([...folders].sort()).toEqual(["electron", "shared"]);
});
