import { describe, expect, it } from "vitest";
import { deskShellPath, openerFolder, type DeskRun } from "./desk-path";

describe("deskShellPath", () => {
  it("asks the launcher for the folder and its view and returns the first line", async () => {
    const seen: string[][] = [];
    const run: DeskRun = async (_ragon, args) => {
      seen.push(args);
      return "/home/u/.ragon/desk/bin:/usr/bin\n";
    };
    expect(await deskShellPath("ragon", "/home/u/Documents/Ragon", null, {}, run)).toBe("/home/u/.ragon/desk/bin:/usr/bin");
    expect(await deskShellPath("ragon", "/home/u/code", "files", {}, run)).toBe("/home/u/.ragon/desk/bin:/usr/bin");
    expect(seen).toEqual([["desk", "shell-path", "/home/u/Documents/Ragon"], ["desk", "shell-path", "/home/u/code", "--view", "files"]]);
  });

  it("answers null for a code project, a relative folder and a launcher that did not answer", async () => {
    expect(await deskShellPath("ragon", "/work/repo", null, {}, async () => "\n")).toBeNull();
    expect(await deskShellPath("ragon", "/work/repo", null, {}, async () => null)).toBeNull();
    let asked = false;
    expect(await deskShellPath("ragon", "relative/dir", null, {}, async () => ((asked = true), "x"))).toBeNull();
    expect(asked).toBe(false);
  });

  it("takes Windows drive-letter folders as absolute and passes them through unchanged", async () => {
    const seen: string[] = [];
    await deskShellPath("ragon.exe", "C:\\Users\\u\\Documents", null, {}, async (_r, args) => (seen.push(args[2]), "C:\\Users\\u\\.ragon\\desk\\bin;C:\\Windows"));
    expect(seen).toEqual(["C:\\Users\\u\\Documents"]);
  });
});

describe("openerFolder", () => {
  const openers = new Set(["thread/start", "thread/resume", "thread/fork"]);
  it("reads the folder and a valid view from a thread opener only", () => {
    expect(openerFolder({ method: "thread/start", params: { cwd: "/a", deskView: "code" } }, openers)).toEqual({ cwd: "/a", view: "code" });
    expect(openerFolder({ method: "thread/start", params: { cwd: "/a", deskView: "x" } }, openers)).toEqual({ cwd: "/a", view: null });
    expect(openerFolder({ method: "turn/start", params: { cwd: "/a" } }, openers)).toBeNull();
    expect(openerFolder({ method: "thread/resume", params: {} }, openers)).toBeNull();
    expect(openerFolder(null, openers)).toBeNull();
  });
});
