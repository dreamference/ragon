// Local environments (environments.ts): reading a file with per-platform scripts, discovery in
// `.ragon/` then `.codex/`, a broken file reported rather than fatal, and the write to `.ragon/` only.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { ICONS, WRITE_FILE, environments, readEnvironment, writeEnvironment } from "./environments";
import { skipWithoutLinks } from "./symlink-support";

const dirs: string[] = [];
function project(): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "env-test-"));
  dirs.push(dir);
  return dir;
}
function put(root: string, file: string, text: string): void {
  fs.mkdirSync(path.dirname(path.join(root, file)), { recursive: true });
  fs.writeFileSync(path.join(root, file), text);
}
afterEach(() => {
  for (const dir of dirs.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

describe("readEnvironment", () => {
  it("reads name, setup and actions, defaulting icon and name", () => {
    const env = readEnvironment('name = " Demo "\nsetup = "make deps"\n[[actions]]\nname = "Run"\nicon = "build"\nscript = "make run"\n[[actions]]\nicon = "nope"\ncommand = "make test"\n', ".codex/environment.toml");
    expect(env.name).toBe("Demo");
    expect(env.folder).toBe(".codex");
    expect(env.setup).toBe("make deps");
    expect(env.actions).toEqual([
      { sourceIndex: 0, name: "Run", icon: "build", script: "make run" },
      { sourceIndex: 1, name: "Action 2", icon: "play", script: "make test" },
    ]);
  });

  it("picks the per-platform script and falls back to the file name", () => {
    const text = '[setup_script]\nscript = "generic"\nlinux = "on linux"\nmacos = { script = "on mac" }\n';
    expect(readEnvironment(text, ".ragon/environments/dev.toml", "linux")).toMatchObject({ name: "dev", setup: "on linux" });
    expect(readEnvironment(text, "x.toml", "darwin").setup).toBe("on mac");
    expect(readEnvironment(text, "x.toml", "win32").setup).toBe("generic");
  });

  it("skips actions without a script and non-table entries", () => {
    const env = readEnvironment('actions = [1, { name = "Empty", script = "  " }]\n', "a.toml", "linux");
    expect(env.actions).toEqual([]);
    expect(env.setup).toBe("");
  });

  it("throws on invalid TOML", () => {
    expect(() => readEnvironment("= nope", "a.toml")).toThrow();
  });
});

describe("environments", () => {
  it("lists .ragon before .codex and reports a broken file", async () => {
    const root = project();
    put(root, ".codex/environment.toml", 'setup = "codex setup"\n');
    put(root, ".ragon/environments/b.toml", 'name = "B"\n');
    put(root, ".ragon/environments/a.toml", 'name = "A"\n');
    put(root, ".ragon/environments/bad.toml", "= nope\n");
    put(root, ".ragon/environments/notes.txt", "ignored");
    const { found, problems } = await environments(root, "linux");
    expect(found.map((e) => e.file)).toEqual([".ragon/environments/a.toml", ".ragon/environments/b.toml", ".codex/environment.toml"]);
    expect(problems).toHaveLength(1);
    expect(problems[0].startsWith(".ragon/environments/bad.toml: ")).toBe(true);
  });

  it("skips files over 256 KiB and returns nothing for an empty project", async () => {
    const root = project();
    expect(await environments(root)).toEqual({ found: [], problems: [] });
    put(root, ".ragon/environment.toml", `name = "Big"\n# ${"x".repeat(256 * 1024)}\n`);
    expect((await environments(root)).found).toEqual([]);
  });
});

describe("writeEnvironment", () => {
  it("saving a name keeps the other platform's scripts (#5940)", async () => {
    const root = project();
    const local = process.platform === "win32" ? "windows" : process.platform === "darwin" ? "macos" : "linux";
    const other = process.platform === "win32" ? "linux" : "windows";
    const otherPlatform = other === "windows" ? "win32" : "linux";
    put(root, WRITE_FILE, `[setup_script]
${local} = "local setup"
${other} = { script = "other setup" }

[[actions]]
name = "Build"
${local} = "local build"
${other} = { script = "other build" }

[[actions]]
name = "Other only"
${other} = "other tests"
`);
    const [initial] = (await environments(root)).found;
    expect(initial.actions.map((action) => action.script)).toEqual(["local build"]);
    await writeEnvironment(root, { ...initial, name: "Renamed" });
    const [saved] = (await environments(root, otherPlatform)).found;
    expect(saved).toMatchObject({
      name: "Renamed",
      setup: "other setup",
      actions: [{ name: "Build", script: "other build" }, { name: "Other only", script: "other tests" }],
    });
  });

  it("updates and removes visible scripts by source row, keeping other scripts (#5940)", async () => {
    const root = project();
    const local = process.platform === "win32" ? "windows" : process.platform === "darwin" ? "macos" : "linux";
    const other = process.platform === "win32" ? "linux" : "windows";
    const otherPlatform = other === "windows" ? "win32" : "linux";
    put(root, WRITE_FILE, `[setup]
command = "shared setup"
${local} = { script = "local setup" }

[[actions]]
name = "Hidden"
${other} = "hidden"

[[actions]]
name = "Build"
command = "shared build"
${local} = "local build"

[[actions]]
name = "Test"
script = "shared test"
${local} = "local test"
`);
    const [initial] = (await environments(root)).found;
    await writeEnvironment(root, {
      ...initial,
      setup: "new setup",
      actions: [{ ...initial.actions[0], script: "new build" }],
    });

    const [saved] = (await environments(root)).found;
    expect(saved.setup).toBe("new setup");
    expect(saved.actions.map((action) => action.script)).toEqual(["new build"]);
    const [otherSaved] = (await environments(root, otherPlatform)).found;
    expect(otherSaved.setup).toBe("shared setup");
    expect(otherSaved.actions.map((action) => action.script)).toEqual(["hidden", "shared build", "shared test"]);
  });

  it("saves edits to the displayed Ragon environment (#5941)", async () => {
    const root = project();
    for (const file of [".ragon/environment.toml", ".ragon/environments/app.toml"]) {
      put(root, file, '[[actions]]\nname = "Run"\nscript = "npm start"\n');
      const initial = (await environments(root)).found[0];
      expect(initial.file).toBe(file);
      await writeEnvironment(root, {
        ...initial,
        actions: [{ ...initial.actions[0], script: "npm run dev" }],
      });
      const { found } = await environments(root);
      expect(found[0].actions[0].script).toBe("npm run dev");
      expect(found.map((environment) => environment.file)).toEqual([file]);
      fs.unlinkSync(path.join(root, file));
    }
  });

  it("writes only under .ragon and round-trips through readEnvironment", async () => {
    const root = project();
    const file = await writeEnvironment(root, {
      name: " Demo ",
      setup: "make deps",
      actions: [{ name: "Run", icon: "bogus", script: "make run" }, { name: "Empty", script: " " }, "text"],
    });
    expect(file).toBe(WRITE_FILE);
    expect(fs.existsSync(path.join(root, ".codex"))).toBe(false);
    expect(fs.readdirSync(path.join(root, ".ragon", "environments"))).toEqual(["default.toml"]);
    const env = readEnvironment(fs.readFileSync(path.join(root, file), "utf8"), file, "linux");
    expect(env).toMatchObject({ name: "Demo", setup: "make deps", folder: ".ragon" });
    expect(env.actions).toEqual([{ sourceIndex: 0, name: "Run", icon: "play", script: "make run" }]);
    expect(ICONS).toContain(env.actions[0].icon);
  });

  it("limits actions to 20 and rejects a non-object", async () => {
    const root = project();
    const actions = Array.from({ length: 30 }, (_, i) => ({ name: `A${i}`, icon: "test", script: "true" }));
    await writeEnvironment(root, { actions });
    const env = readEnvironment(fs.readFileSync(path.join(root, WRITE_FILE), "utf8"), WRITE_FILE, "linux");
    expect(env.actions).toHaveLength(20);
    await expect(writeEnvironment(root, [])).rejects.toThrow("an environment is an object");
  });

  it("refuses a linked .ragon folder", async (context) => {
    const root = project();
    const elsewhere = project();
    skipWithoutLinks(context);
    fs.symlinkSync(elsewhere, path.join(root, ".ragon"));
    await expect(writeEnvironment(root, { name: "X" })).rejects.toThrow("is a link");
    expect(fs.readdirSync(elsewhere)).toEqual([]);
  });
});
