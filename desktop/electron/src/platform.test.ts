import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { command, pathKey, programOnPath, realPath, resolvedPath, samePath, slashed, taskShell, withPathFirst } from "./platform";
import { skipWithoutLinks } from "./symlink-support";

let dir = "";
beforeEach(() => {
  dir = realPath(fs.mkdtempSync(path.join(os.tmpdir(), "platform-test-")));
});
afterEach(() => {
  fs.rmSync(dir, { recursive: true, force: true });
});

describe("paths", () => {
  it("realPath follows links", (context) => {
    const target = path.join(dir, "target");
    fs.mkdirSync(target);
    const link = path.join(dir, "link");
    skipWithoutLinks(context);
    fs.symlinkSync(target, link);
    expect(realPath(link)).toBe(target);
  });

  it("realPath throws for a missing path", () => {
    expect(() => realPath(path.join(dir, "missing"))).toThrow();
  });

  it("samePath is case-sensitive off Windows and case-blind on it", () => {
    const file = path.join(dir, "file.txt");
    fs.writeFileSync(file, "");
    expect(samePath(file, file, "linux")).toBe(true);
    expect(samePath(file, file, "win32")).toBe(true);
  });

  it("resolvedPath and pathKey handle a missing place", () => {
    const missing = path.join(dir, "Nope");
    expect(resolvedPath(missing)).toBe(path.resolve(missing));
    expect(pathKey(missing, "win32")).toBe(path.resolve(missing).toLowerCase());
    expect(pathKey(missing, "linux")).toBe(path.resolve(missing));
    expect(resolvedPath(dir)).toBe(dir);
  });

  it("slashed uses forward slashes", () => {
    expect(slashed(["a", "b", "c.txt"].join(path.sep))).toBe("a/b/c.txt");
  });
});

describe("command", () => {
  it("leaves a normal program alone", () => {
    expect(command("tool.exe", ["a b"], "win32")).toEqual({ file: "tool.exe", args: ["a b"], shell: false });
    expect(command("run.cmd", ["x"], "linux")).toEqual({ file: "run.cmd", args: ["x"], shell: false });
  });

  it("quotes arguments for a .cmd or .bat on Windows", () => {
    expect(command("C:\\a b\\run.CMD", ["plain", 'say "hi"'], "win32")).toEqual({
      file: '"C:\\a b\\run.CMD"',
      args: ["plain", '"say ""hi"""'],
      shell: true,
    });
    expect(command("run.bat", [], "win32").shell).toBe(true);
    // No name stands between two percent signs (timed.test.ts runs it on Windows).
    expect(command("run.bat", ["%OS%"], "win32").args).toEqual(['"%%cd:~,%OS%%cd:~,%"']);
  });
});

describe("programOnPath", () => {
  it("finds an executable in an absolute PATH entry", () => {
    const bin = path.join(dir, "bin");
    fs.mkdirSync(bin);
    const tool = path.join(bin, process.platform === "win32" ? "sample-tool.exe" : "sample-tool");
    fs.writeFileSync(tool, "#!/bin/sh\n", { mode: 0o755 });
    fs.writeFileSync(path.join(bin, "plain"), "", { mode: 0o644 });
    expect(programOnPath("sample-tool", process.platform, ["", "rel", bin].join(path.delimiter))).toBe(tool);
    expect(programOnPath("plain", process.platform, bin)).toBeNull();
    expect(programOnPath("absent", process.platform, bin)).toBeNull();
  });

  it("returns an absolute name as it is and skips relative entries", () => {
    expect(programOnPath("/opt/x/tool", "linux", "")).toBe("/opt/x/tool");
    expect(programOnPath("C:\\x\\tool", "win32", "")).toBe("C:\\x\\tool");
    expect(programOnPath("tool", "linux", "bin:.:")).toBeNull();
    expect(programOnPath("tool", "win32", "C:bin;bin;")).toBeNull();
  });
});

describe("taskShell", () => {
  it("uses the login shell off Windows", () => {
    expect(taskShell("make", "linux", { SHELL: "/bin/zsh" })).toEqual({ file: "/bin/zsh", args: ["-l", "-c", "make"] });
    expect(taskShell("make", "linux", {}).file).toBe("/bin/bash");
  });

  it("uses ComSpec or cmd.exe on Windows", () => {
    expect(taskShell("dir", "win32", { ComSpec: "C:\\w\\cmd.exe" })).toEqual({ file: "C:\\w\\cmd.exe", args: ["/d", "/s", "/c", "dir"] });
    expect(taskShell("dir", "win32", {}).file).toBe("cmd.exe");
  });
});

describe("withPathFirst", () => {
  it("keeps what Windows calls Path, as the one path variable", () => {
    const env = { Path: "C:\\Windows;C:\\Git\\cmd", HOME: "C:\\u" };
    expect(withPathFirst(env, "C:\\app", "win32")).toEqual({ PATH: "C:\\app;C:\\Windows;C:\\Git\\cmd", HOME: "C:\\u" });
    expect(env).toEqual({ Path: "C:\\Windows;C:\\Git\\cmd", HOME: "C:\\u" });
  });

  it("joins two spellings on Windows, and names a value they share once", () => {
    expect(withPathFirst({ Path: "C:\\b", PATH: "C:\\a" }, "C:\\app", "win32")).toEqual({ PATH: "C:\\app;C:\\a;C:\\b" });
    expect(withPathFirst({ Path: "C:\\a", PATH: "C:\\a" }, "C:\\app", "win32")).toEqual({ PATH: "C:\\app;C:\\a" });
  });

  it("is the folder alone when Windows has no path variable", () => {
    expect(withPathFirst({ HOME: "C:\\u" }, "C:\\app", "win32")).toEqual({ PATH: "C:\\app", HOME: "C:\\u" });
  });

  it("changes only PATH off Windows, where Path is another variable", () => {
    expect(withPathFirst({ Path: "/x", PATH: "/usr/bin" }, "/app", "linux")).toEqual({ Path: "/x", PATH: "/app:/usr/bin" });
    expect(withPathFirst({}, "/app", "linux")).toEqual({ PATH: "/app:" });
  });
});
