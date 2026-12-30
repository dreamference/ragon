// Earlier questions for the agent (DESKTOP_PARITY_CLAUDE §4.4): the copies and the skill, on and off.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";

import { HISTORY_DIR, MAX_BYTES, SKILL_DIR, disableRecall, enableRecall, pruneRecall, recallIndex, recallOn, writeRecall } from "./recall";

const homes: string[] = [];
const home = () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-recall-"));
  homes.push(dir);
  return dir;
};
afterEach(() => {
  for (const dir of homes.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

describe("earlier questions", () => {
  it("disabling recall preserves a user-authored skill (#5945)", () => {
    const h = home();
    const folder = path.join(h, SKILL_DIR);
    const skill = path.join(folder, "SKILL.md");
    const helper = path.join(folder, "helper.txt");
    fs.mkdirSync(folder, { recursive: true });
    fs.writeFileSync(skill, "# My earlier questions");
    fs.writeFileSync(helper, "kept alongside the skill");

    disableRecall(h);

    expect(fs.existsSync(skill)).toBe(true);
    expect(fs.readFileSync(skill, "utf8")).toBe("# My earlier questions");
    expect(fs.readFileSync(helper, "utf8")).toBe("kept alongside the skill");
  });

  it("enabling recall preserves a user-authored skill (#5945)", () => {
    const h = home();
    const folder = path.join(h, SKILL_DIR);
    const skill = path.join(folder, "SKILL.md");
    fs.mkdirSync(folder, { recursive: true });
    fs.writeFileSync(skill, "# My earlier questions");

    enableRecall(h);

    expect(fs.readFileSync(skill, "utf8")).toBe("# My earlier questions");
    expect(recallOn(h)).toBe(false);
  });

  it("removes the generated skill and retained copies, preserving adjacent files (#5945)", () => {
    const h = home();
    enableRecall(h);
    writeRecall(h, "t1", 1, "# Question");
    const helper = path.join(h, SKILL_DIR, "helper.txt");
    fs.writeFileSync(helper, "mine");

    disableRecall(h);

    expect(fs.readFileSync(helper, "utf8")).toBe("mine");
    expect(fs.existsSync(path.join(h, SKILL_DIR, "SKILL.md"))).toBe(false);
    expect(fs.existsSync(path.join(h, HISTORY_DIR))).toBe(false);
  });

  // Windows makes links only for an administrator or in developer mode.
  it.skipIf(process.platform === "win32").each(["skills", SKILL_DIR])("works through a linked %s folder, and leaves the link (#5945)", (linked) => {
    const h = home();
    const target = path.join(home(), "kept-elsewhere");
    fs.mkdirSync(target);
    fs.mkdirSync(path.dirname(path.join(h, linked)), { recursive: true });
    fs.symlinkSync(target, path.join(h, linked));

    enableRecall(h);
    expect(recallOn(h)).toBe(true);
    writeRecall(h, "t1", 1, "# Question");
    writeRecall(h, "t2", 1, "# Question");
    expect(pruneRecall(h, ["t2"])).toBe(1);

    disableRecall(h);
    expect(recallOn(h)).toBe(false);
    expect(fs.existsSync(path.join(h, SKILL_DIR, "SKILL.md"))).toBe(false);
    expect(fs.existsSync(path.join(h, HISTORY_DIR))).toBe(false);
    expect(fs.lstatSync(path.join(h, linked)).isSymbolicLink()).toBe(true);
    expect(fs.statSync(target).isDirectory()).toBe(true);
  });

  it.skipIf(process.platform === "win32")("leaves a user's own skill behind a linked folder alone (#5945)", () => {
    const h = home();
    const target = home();
    fs.writeFileSync(path.join(target, "SKILL.md"), "# My earlier questions");
    fs.mkdirSync(path.join(h, "skills"));
    fs.symlinkSync(target, path.join(h, SKILL_DIR));

    enableRecall(h);
    expect(recallOn(h)).toBe(false);
    disableRecall(h);
    expect(fs.readFileSync(path.join(target, "SKILL.md"), "utf8")).toBe("# My earlier questions");
  });

  it("keeps nothing while off, and refuses a write", () => {
    const h = home();
    expect(recallOn(h)).toBe(false);
    expect(() => writeRecall(h, "t1", 1, "# Q")).toThrow(/off/);
    expect(fs.existsSync(path.join(h, HISTORY_DIR))).toBe(false);
  });

  it("on: a skill naming the folder, copies kept by thread, archived ones dropped; off deletes it all", () => {
    const h = home();
    enableRecall(h);
    const skill = fs.readFileSync(path.join(h, SKILL_DIR, "SKILL.md"), "utf8");
    expect(skill).toMatch(/^---\nname: earlier-questions\ndescription: /);
    expect(skill).toContain(path.join(h, HISTORY_DIR));
    expect(skill).toContain("Only read them");
    writeRecall(h, "t1", 100, "# NVFP4\n\nAnswer one");
    writeRecall(h, "t2", 200, "# Memory\n\nAnswer two");
    expect(recallIndex(h)).toEqual({ t1: 100, t2: 200 });
    // POSIX modes only: Windows has none (its ACLs keep the profile private).
    if (process.platform !== "win32") expect(fs.statSync(path.join(h, HISTORY_DIR, "t1.md")).mode & 0o777).toBe(0o600);
    expect(() => writeRecall(h, "../evil", 1, "x")).toThrow(/thread id/);
    expect(() => writeRecall(h, "t3", 1, 42)).toThrow(/text/);
    // A long one keeps its start, and no character cut in half.
    writeRecall(h, "t4", 1, `x${"é".repeat(MAX_BYTES)}`);
    expect(fs.readFileSync(path.join(h, HISTORY_DIR, "t4.md"), "utf8")).toContain("is not kept");
    expect(fs.readFileSync(path.join(h, HISTORY_DIR, "t4.md"), "utf8")).not.toContain("\uFFFD");
    expect(pruneRecall(h, ["t2"])).toBe(2);
    expect(fs.readdirSync(path.join(h, HISTORY_DIR)).sort()).toEqual(["index.json", "t2.md"]);
    expect(recallIndex(h)).toEqual({ t2: 200 });
    disableRecall(h);
    expect(fs.existsSync(path.join(h, HISTORY_DIR))).toBe(false);
    expect(fs.existsSync(path.join(h, SKILL_DIR))).toBe(false);
    expect(recallOn(h)).toBe(false);
  });
});
