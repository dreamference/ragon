// The debug-port helper's own checks (debug-port.ts), with no app and no display: the endpoint read
// from Chromium's DevToolsActivePort file, the installed app's place per platform, the result file.
import { chromium, expect, test } from "@playwright/test";
import fs from "node:fs";
import Module, { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { bundledRagon, confirmPrimary, endpointFromActivePort, inUseNodeProblem, installedAppCandidates, nodesTableInUseProblem, servingProblem, terminalSignIn, versionLine, writeResult } from "./debug-port";

test("the DevToolsActivePort file names the browser endpoint, and nothing else passes", () => {
  expect(endpointFromActivePort("41235\n/devtools/browser/0f5c-11aa\n")).toBe("ws://127.0.0.1:41235/devtools/browser/0f5c-11aa");
  expect(endpointFromActivePort("41235\r\n/devtools/browser/0f5c\r\n")).toBe("ws://127.0.0.1:41235/devtools/browser/0f5c");
  expect(endpointFromActivePort("")).toBeNull();
  expect(endpointFromActivePort("41235\n")).toBeNull();
  expect(endpointFromActivePort("x1\n/devtools/browser/a\n")).toBeNull();
  expect(endpointFromActivePort("41235\n/devtools/page/a\n")).toBeNull();
});

test("a scratch profile's primary is confirmed with the certificate it showed, and a refusal stops the check", () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-confirm-"));
  const certificate = "a1".repeat(32);
  /** A launcher that answers `look`, then `bind`; what it was asked is in `asked`. */
  const launcher = (look: object, bind: object, asked: string[][]) => ((file: string, args: string[], options: { env: NodeJS.ProcessEnv }) => {
    expect(file).toBe(bundledRagon("/opt/Ragon/Ragon"));
    expect(options.env.CODEX_HOME).toBe(path.join(home, ".ragon"));
    asked.push(args);
    return `a note first\n${JSON.stringify(args.includes("--look") ? look : bind)}\n`;
  }) as never;
  try {
    const asked: string[][] = [];
    confirmPrimary("/opt/Ragon/Ragon", "studio", home, {}, launcher({ certificate, error: null }, { ok: true }, asked));
    expect(asked).toEqual([["login", "--primary", "studio", "--look", "--json"], ["login", "--primary", "studio", "--fingerprint", certificate, "--json"]]);
    for (const look of [{ certificate: null, error: "nothing answers" }, { certificate, error: "nothing answers" }, { certificate: null, error: null }]) {
      const tried: string[][] = [];
      expect(() => confirmPrimary("/opt/Ragon/Ragon", "studio", home, {}, launcher(look, { ok: true }, tried))).toThrow(/studio was not found/);
      expect(tried).toHaveLength(1);
    }
    expect(() => confirmPrimary("/opt/Ragon/Ragon", "studio", home, {}, launcher({ certificate, error: null }, { ok: false, message: "another identity" }, []))).toThrow(/another identity/);
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a sign-in in a terminal beside the app hands the password over stdin, never as an argument", () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-terminal-"));
  const certificate = "a1".repeat(32);
  const asked: { args: string[]; input: unknown }[] = [];
  const launcher = ((_file: string, args: string[], options: { input?: string }) => {
    asked.push({ args, input: options.input });
    return `${JSON.stringify(args.includes("--look") ? { certificate, error: null } : { ok: true })}\n`;
  }) as never;
  try {
    terminalSignIn("/opt/Ragon/Ragon", "studio", home, "ada", "fixture-word", launcher);
    expect(asked).toEqual([
      { args: ["login", "--primary", "studio", "--look", "--json"], input: undefined },
      { args: ["login", "--primary", "studio", "--fingerprint", certificate, "--form-stdin", "--json"], input: '{"mode":"signIn","username":"ada","password":"fixture-word"}\n' },
    ]);
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

// #1396: a Windows app prints an empty line first, and an empty version made a check pass on nothing.
test("the version is the first line with text, and an output without one fails", () => {
  expect(versionLine("Ragon 0.9.0\nragon 0.9.0\n")).toBe("Ragon 0.9.0");
  expect(versionLine("\r\nRagon 0.9.0\r\nragon 0.9.0\r\n")).toBe("Ragon 0.9.0");
  for (const nothing of ["", "\r\n", " \n\n"]) expect(() => versionLine(nothing)).toThrow(/no version/);
});

test("the installed app is looked for where each platform's installer puts it", () => {
  const windows = installedAppCandidates("win32", { LOCALAPPDATA: "C:\\Users\\u\\AppData\\Local" });
  expect(windows).toEqual(["C:\\Users\\u\\AppData\\Local\\Programs\\Ragon\\App\\Ragon.exe"]);
  expect(installedAppCandidates("darwin", { HOME: "/Users/u" })).toEqual([
    "/Applications/Ragon.app/Contents/MacOS/Ragon",
    "/Users/u/Applications/Ragon.app/Contents/MacOS/Ragon",
  ]);
  expect(installedAppCandidates("linux", {})).toEqual([]);
});

function candidatesWithHostPath(hostPath: typeof path.posix, platform: NodeJS.Platform, env: NodeJS.ProcessEnv): string[] {
  const req = createRequire(__filename);
  const resolved = req.resolve("./debug-port");
  const loader = Module as unknown as { _load: (request: string, parent: unknown, isMain: boolean) => unknown };
  const realLoad = loader._load;
  const saved = req.cache[resolved];
  delete req.cache[resolved];
  loader._load = (request, parent, isMain) =>
    (request === "node:path" || request === "path") && (parent as { filename?: string } | null)?.filename === resolved
      ? { ...hostPath, posix: path.posix, win32: path.win32 }
      : realLoad.call(Module, request, parent, isMain);
  try {
    return (req("./debug-port") as typeof import("./debug-port")).installedAppCandidates(platform, env);
  } finally {
    loader._load = realLoad;
    if (saved) req.cache[resolved] = saved;
    else delete req.cache[resolved];
  }
}

// #1512: on Windows `path.join` uses backslashes, which turned the Mac candidate into `\Users\u\...`.
test("the installed app paths keep each target platform's separators on Windows and POSIX hosts", () => {
  for (const hostPath of [path.win32, path.posix]) {
    expect(candidatesWithHostPath(hostPath, "win32", { LOCALAPPDATA: "C:\\Users\\u\\AppData\\Local" })).toEqual([
      "C:\\Users\\u\\AppData\\Local\\Programs\\Ragon\\App\\Ragon.exe",
    ]);
    expect(candidatesWithHostPath(hostPath, "win32", { USERPROFILE: "C:\\Users\\u" })).toEqual([
      "C:\\Users\\u\\AppData\\Local\\Programs\\Ragon\\App\\Ragon.exe",
    ]);
    expect(candidatesWithHostPath(hostPath, "darwin", { HOME: "/Users/u" })).toEqual([
      "/Applications/Ragon.app/Contents/MacOS/Ragon",
      "/Users/u/Applications/Ragon.app/Contents/MacOS/Ragon",
    ]);
    expect(candidatesWithHostPath(hostPath, "darwin", { HOME: "/Users/u/" })).toEqual([
      "/Applications/Ragon.app/Contents/MacOS/Ragon",
      "/Users/u/Applications/Ragon.app/Contents/MacOS/Ragon",
    ]);
    expect(candidatesWithHostPath(hostPath, "linux", {})).toEqual([]);
  }
});

test("the result file records the build and every assertion, and fails when one did", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-debug-port-result-"));
  try {
    const file = path.join(dir, "out", "w19.json");
    writeResult(file, { version: "0.9.11", exe: "/opt/Ragon/ragon-app", node: "node-a" }, [{ name: "sign in", ok: true }, { name: "sign out", ok: false, detail: "timeout" }]);
    const result = JSON.parse(fs.readFileSync(file, "utf8"));
    expect(result).toMatchObject({ schema: 1, version: "0.9.11", app: "ragon-app", node: "node-a", ok: false });
    expect(result.assertions).toHaveLength(2);
    writeResult(file, { version: "0.9.11", exe: "x", node: "n" }, []);
    expect(JSON.parse(fs.readFileSync(file, "utf8")).ok).toBe(false);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("the row in use must name the node exactly: another node whose name contains it fails", () => {
  // Review rv3: node-10 in use, node-1 asked for.
  expect(inUseNodeProblem("node-10 · in use", "node-1")).toBe('the node in use is "node-10", not node-1');
  expect(inUseNodeProblem("node-1 · in use", "node-10")).toBe('the node in use is "node-1", not node-10');
  expect(inUseNodeProblem("my-node-1 · in use", "node-1")).toContain("not node-1");
  expect(inUseNodeProblem("node-1\u00a0·\u00a0in use\n", "node-1")).toBeNull();
  expect(inUseNodeProblem("node-1 · in use", "node-1")).toBeNull();
  expect(inUseNodeProblem("node-1", "node-1")).toBe('the row "node-1" is not the node in use');
  expect(inUseNodeProblem("node-1 · in use", "")).toContain("RAGON_GATE_NODE");
});

// A headless Chrome: RAGON_E2E_CHROME, or the system's (none: the test is skipped).
const chrome = [process.env.RAGON_E2E_CHROME ?? "", "/usr/bin/google-chrome", "/usr/bin/chromium-browser", "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"].find((p) => p && fs.existsSync(p));

// SettingsDialog's Nodes rows (label, then " · in use"; the model cell), as the app renders them.
const nodesTable = (rows: [string, boolean][]) =>
  `<table class="shortcut-table nodes" aria-label="Nodes"><tbody>${rows
    .map(([name, inUse]) => `<tr class="${inUse ? "node in-use" : "node"}"><td>${name}${inUse ? '<span class="node-current"> · in use</span>' : ""}</td><td class="planned-note">RadixArk/Qwen3.8-27B-NVFP4 · Ragon 0.9.11</td><td></td></tr>`)
    .join("")}</tbody></table>`;

test("the W19 node check on a table where node-10 is in use does not pass for node-1", async () => {
  test.skip(!chrome, "no Chrome to run headless");
  const browser = await chromium.launch({ executablePath: chrome, headless: true });
  try {
    const page = await browser.newPage();
    // Review rv3's case: node-1 asked for, node-10 in use with the same model and version.
    await page.setContent(nodesTable([["node-1", false], ["node-10", true]]));
    expect(await nodesTableInUseProblem(page, "node-1")).toBe('the node in use is "node-10", not node-1');
    expect(await nodesTableInUseProblem(page, "node-10")).toBeNull();
    await page.setContent(nodesTable([["node-1", true], ["node-10", false]]));
    expect(await nodesTableInUseProblem(page, "node-1")).toBeNull();
    await page.setContent(nodesTable([["node-1", false], ["node-10", false]]));
    expect(await nodesTableInUseProblem(page, "node-1")).toBe("0 rows of the Nodes table are in use");
  } finally {
    await browser.close();
  }
});

test("a node row passes only while it shows the expected model served, never a state in its place", () => {
  const model = "RadixArk/Qwen3.8-27B-NVFP4";
  expect(servingProblem(`${model} (262,144 tokens) · Ragon 0.9.11`, model, "0.9.11")).toBeNull();
  expect(servingProblem(`${model} (262\u202f144 tokens) · Ragon 0.9.11`, model, "0.9.11")).toBeNull();
  expect(servingProblem(`${model} · not a coding model`, model)).toBeNull();
  // Model-less rows: SettingsDialog shows the node's state where the model goes.
  for (const state of ["loading", "stopped", "ready", "not answering"]) {
    expect(servingProblem(`${state} · Ragon 0.9.11`, model, "0.9.11")).toContain(`shows "${state} · Ragon 0.9.11"`);
  }
  expect(servingProblem("Qwen/Other (32,768 tokens) · Ragon 0.9.11", model, "0.9.11")).toContain("not RadixArk/Qwen3.8-27B-NVFP4 served");
  expect(servingProblem(`${model} · Ragon 0.9.10`, model, "0.9.11")).toContain("does not report Ragon 0.9.11");
  expect(servingProblem(`${model} · Ragon 0.9.11`, "")).toContain("RAGON_GATE_NODE_MODEL");
});

