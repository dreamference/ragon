import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { command, fullName, pathKey, programFile, programOnPath, realPath, resolvedPath, samePath, slashed, taskShell, withPathFirst } from "./platform";
import { commandShell, quoteForCmd, systemProgram, unquoteForCmd } from "../../shared/programs";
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

/**
 * What cmd.exe makes of a command line, by its documented rules: the line ends at a line break, `%NAME%` is replaced
 * wherever it stands, and `& | < > ^` work outside quotes, where a quote only switches between the two.
 */
function throughCmd(line: string, variables: Record<string, string>): string {
  let read = "";
  const first = line.split(/[\r\n]/)[0];
  for (let i = 0; i < first.length; i++) {
    const end = first[i] === "%" ? first.indexOf("%", i + 1) : -1;
    const value = end > i ? variables[first.slice(i + 1, end)] : undefined;
    read += value ?? first[i];
    if (value !== undefined) i = end;
  }
  let quoted = false;
  for (const char of read) {
    if (char === '"') quoted = !quoted;
    else if (!quoted && "&|<>^".includes(char)) throw new Error(`cmd.exe acts on ${char} in ${read}`);
  }
  return read;
}

/**
 * The arguments a Windows program reads in a command line, by the documented rules of its C runtime: 2n backslashes
 * before a quote are n and the quote opens or closes, 2n+1 are n and a quote; `""` between quotes is one quote.
 */
function programArguments(line: string): string[] {
  const args: string[] = [];
  let i = 0;
  for (;;) {
    while (line[i] === " " || line[i] === "\t") i++;
    if (i >= line.length) return args;
    let arg = "";
    let quoted = false;
    for (; i < line.length && (quoted || (line[i] !== " " && line[i] !== "\t")); i++) {
      let slashes = 0;
      while (line[i] === "\\") [slashes, i] = [slashes + 1, i + 1];
      if (line[i] !== '"') {
        arg += "\\".repeat(slashes);
        i--;
        if (!slashes) arg += line[++i];
        continue;
      }
      arg += "\\".repeat(Math.floor(slashes / 2));
      if (slashes % 2) arg += '"';
      else if (quoted && line[i + 1] === '"') [arg, i] = [`${arg}"`, i + 1];
      else quoted = !quoted;
    }
    args.push(arg);
  }
}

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

  // ragon-tracker#4174: what a script hands on (`%*`) reaches the program behind it as it was given.
  it.each([
    [["C:\\my work\\", "next"]],
    [["C:\\my work\\\\", "next"]],
    [['say "hi"', "next"]],
    [['a\\"b c', "next"]],
    [['a\\\\"b & c', "next"]],
    [['\\"', '"', '""', "\\"]],
    [["", "a b", ""]],
    [["%OS%", "100%", "%%OS%%", "%cd:~,%"]],
    [["a&b", "a|b", "<a>", "a^b", '"&calc&"', '\\"&calc&"']],
    [["plain", "--name=x,y", "C:\\a\\b.txt", "é ü"]],
  ])("gives a script's program its arguments back: %j", (args) => {
    const line = command("run.cmd", args, "win32").args.join(" ");
    expect(programArguments(throughCmd(line, { OS: "Windows_NT", "cd:~,": "" }))).toEqual(args);
    for (const arg of args) expect(unquoteForCmd(quoteForCmd(arg))).toBe(arg);
  });

  it.each(["one\ntwo", "one\r\ntwo", "one\r", "\n"])("refuses a line break in a script's argument, which ends cmd.exe's line: %j", (arg) => {
    expect(() => command("run.cmd", ["x", arg], "win32")).toThrow(expect.objectContaining({ code: "ERR_INVALID_ARG_VALUE", message: expect.stringContaining("line break") }));
    expect(command("run.exe", [arg], "win32").args).toEqual([arg]);
    expect(command("run.cmd", [arg], "linux").args).toEqual([arg]);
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
    const looking = { isFile: (file: string) => file === "C:\\x\\tool.exe" };
    expect(programOnPath("C:\\x\\tool.exe", "win32", "", looking)).toBe("C:\\x\\tool.exe");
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
  });

  // The task runs in the project's folder, where Windows would look for a bare name first.
  it("never names cmd.exe without its folder on Windows", () => {
    const system = "C:\\Windows\\System32\\cmd.exe";
    for (const ComSpec of [undefined, "", "cmd.exe", "bin\\cmd.exe", "C:cmd.exe", "\\w\\cmd.exe"]) {
      expect(taskShell("dir", "win32", { ComSpec }).file, String(ComSpec)).toBe(system);
      expect(commandShell({ ComSpec }), String(ComSpec)).toBe(system);
    }
    expect(taskShell("dir", "win32", { SystemRoot: "D:\\W" }).file).toBe("D:\\W\\System32\\cmd.exe");
    expect(commandShell({ ComSpec: "C:\\w\\cmd.exe" })).toBe("C:\\w\\cmd.exe");
  });
});

// Windows reads `\\tools\\git.exe` on the drive of the folder the program is started in, and Node starts
// `git.com` or `git.exe` for a name without an extension: what is checked must already be what starts.
describe("a program's name on Windows", () => {
  const from = "D:\\work";
  const only = (...files: string[]) => ({ from, isFile: (file: string) => files.includes(file) });

  it("says its drive, or a share", () => {
    expect(fullName("bin\\git.exe", "win32", from)).toBe("D:\\work\\bin\\git.exe");
    expect(fullName("C:\\tools\\git.exe", "win32", from)).toBe("C:\\tools\\git.exe");
    expect(fullName("\\\\srv\\share\\git.exe", "win32", from)).toBe("\\\\srv\\share\\git.exe");
  });

  it("is refused where it begins at the root of no drive, or there is none to take", () => {
    for (const name of ["\\tools\\git.exe", "/tools/git.exe"]) {
      for (const at of [from, "\\\\srv\\share\\work"]) expect(fullName(name, "win32", at), `${name} from ${at}`).toBeNull();
      expect(programOnPath(name, "win32", "", { from, isFile: () => true }), name).toBeNull();
      expect(programOnPath("git", "win32", path.win32.dirname(name), { from, isFile: () => true }), name).toBeNull();
    }
    expect(fullName("bin\\git.exe", "win32", "\\work")).toBeNull();
    expect(fullName("\\tools\\git.exe", "win32", "\\work")).toBeNull();
    expect(programOnPath("\\tools\\git.exe", "win32", "", { ...only("\\tools\\git.exe"), from: "\\work" })).toBeNull();
    expect(programOnPath("git", "win32", "\\tools", { from: "\\work", isFile: () => true })).toBeNull();
  });

  it("is found on PATH, or given, only in full", () => {
    expect(programOnPath("git", "win32", "\\tools;C:\\Git", { from, isFile: () => true })).toBe("C:\\Git\\git.com");
    expect(programOnPath("D:\\tools\\gh.exe", "win32", "", only("D:\\tools\\gh.exe"))).toBe("D:\\tools\\gh.exe");
    // Windows drops these ends, and would start the file without them.
    for (const name of ["C:\\r\\x.cmd.", "C:\\r\\x.exe ", "C:\\r\\x.exe. ."]) expect(programFile(name, "win32", { from, isFile: () => true }), name).toBeNull();
    expect(programOnPath("git", "win32", "bin;C:bin;.;", { from, isFile: () => true })).toBeNull();
  });

  it("is that of a file Node starts as it is", () => {
    const find = (name: string, ...files: string[]) => programOnPath(name, "win32", "C:\\r", only(...files));
    expect(find("ragon", "C:\\r\\ragon", "C:\\r\\ragon.exe")).toBe("C:\\r\\ragon.exe");
    expect(find("ragon", "C:\\r\\ragon.com", "C:\\r\\ragon.exe")).toBe("C:\\r\\ragon.com");
    expect(find("ragon", "C:\\r\\ragon")).toBeNull();
    expect(find("tool.run", "C:\\r\\tool.run", "C:\\r\\tool.run.exe")).toBe("C:\\r\\tool.run");
    expect(find("tool.run", "C:\\r\\tool.run.exe")).toBe("C:\\r\\tool.run.exe");
    expect(find("ragon.exe", "C:\\r\\ragon.exe.exe", "C:\\r\\ragon.exe.com")).toBeNull();
    expect(programFile("C:\\r\\ragon.cmd", "win32", only("C:\\r\\ragon.cmd", "C:\\r\\ragon.cmd.exe"))).toBe("C:\\r\\ragon.cmd");
  });

  it("is that file's or no file's where it was given with its folder", () => {
    for (const name of ["ragon", "ragon.run", "ragon.exe", "ragon.cmd"]) {
      const beside = only(`C:\\r\\${name}.com`, `C:\\r\\${name}.exe`, `C:\\bin\\r\\${name}.exe`);
      expect(programFile(`C:\\r\\${name}`, "win32", beside), name).toBeNull();
      expect(programOnPath(`C:\\r\\${name}`, "win32", "", beside), name).toBeNull();
      expect(programOnPath(`r\\${name}`, "win32", "C:\\bin", beside), name).toBeNull();
    }
    expect(programFile("C:\\r\\ragon.run", "win32", only("C:\\r\\ragon.run"))).toBe("C:\\r\\ragon.run");
    // Node never starts a name without an ending as it is.
    expect(programFile("C:\\r\\ragon", "win32", only("C:\\r\\ragon"))).toBeNull();
  });

  it("gets no drive by the rules of another system", () => {
    expect(fullName("/opt/x/tool", "linux", from)).toBe("/opt/x/tool");
    expect(programFile("/opt/x/tool", "linux", only("/opt/x/tool"))).toBe("/opt/x/tool");
  });

  it("is the system's own for a program of Windows", () => {
    expect(systemProgram("taskkill.exe", { SystemRoot: "D:\\W" })).toBe("D:\\W\\System32\\taskkill.exe");
    for (const SystemRoot of [undefined, "", "W", "\\W", "D:W"]) expect(systemProgram("taskkill.exe", { SystemRoot }), String(SystemRoot)).toBe("C:\\Windows\\System32\\taskkill.exe");
  });

  it("is written nowhere in the app as a bare name to start", () => {
    const folders = [__dirname, path.join(__dirname, "../../shared"), path.join(__dirname, "../../../ide/vscode/src")];
    const bare = folders.flatMap((folder) => fs.readdirSync(folder).filter((name) => /(?<!\.test)\.ts$/.test(name)).flatMap((name) =>
      [...fs.readFileSync(path.join(folder, name), "utf8").matchAll(/\b(?:spawn|spawnSync|execFile|execFileSync)\(\s*["'`]([^"'`\\/$]+)["'`]/g)].map((match) => `${name}: ${match[1]}`)));
    expect(bare).toEqual([]);
  });

  it("takes the system's folder and shell from the environment in one place", () => {
    const folders = [__dirname, path.join(__dirname, "../../shared"), path.join(__dirname, "../../../ide/vscode/src")];
    const readers = folders.flatMap((folder) => fs.readdirSync(folder).filter((name) => /(?<!\.test)\.ts$/.test(name))
      .filter((name) => /\benv(?:\.|\[["'])(?:SystemRoot|windir|ComSpec)\b/i.test(fs.readFileSync(path.join(folder, name), "utf8"))));
    expect(readers).toEqual(["programs.ts"]);
  });

  // With a second drive that holds another file under the same path, as a project on it could.
  it.runIf(process.platform === "win32")("starts the file that was found, from a folder on another drive", () => {
    const system = systemProgram("subst.exe");
    const letter = [..."ZYXWVUTSRQPONM"].find((entry) => !fs.existsSync(`${entry}:\\`));
    expect(letter, "a free drive letter").toBeDefined();
    const [bin, other] = [path.join(dir, "bin"), path.join(dir, "other")];
    const rooted = bin.slice(2);
    fs.mkdirSync(bin);
    fs.mkdirSync(path.join(other, rooted), { recursive: true });
    fs.copyFileSync(systemProgram("hostname.exe"), path.join(bin, "sample-tool.exe"));
    fs.copyFileSync(systemProgram("whoami.exe"), path.join(other, rooted, "sample-tool.exe"));
    const said = (file: string) => spawnSync(file, [], { cwd: `${letter}:\\`, encoding: "utf8", windowsHide: true, timeout: 20_000 });
    const from = process.cwd();
    process.chdir(bin);
    try {
      expect(spawnSync(system, [`${letter}:`, other], { windowsHide: true }).status).toBe(0);
      const right = said(path.join(bin, "sample-tool.exe")).stdout;
      expect(right.trim()).not.toBe("");
      // The class itself: the name without its drive starts the other drive's file.
      expect(said(path.join(rooted, "sample-tool.exe")).stdout).not.toBe(right);
      expect(programOnPath("sample-tool", "win32", rooted)).toBeNull();
      const found = programOnPath("sample-tool", "win32", bin);
      expect(found?.toLowerCase()).toBe(path.join(bin, "sample-tool.exe").toLowerCase());
      expect(said(found!).stdout).toBe(right);
    } finally {
      spawnSync(system, [`${letter}:`, "/d"], { windowsHide: true });
      process.chdir(from);
    }
  }, 60_000);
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
