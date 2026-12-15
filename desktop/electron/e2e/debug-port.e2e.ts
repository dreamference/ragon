// The debug-port helper's own checks (debug-port.ts), with no app and no display: the endpoint read
// from Chromium's DevToolsActivePort file, the installed app's place per platform, the result file.
import { expect, test } from "@playwright/test";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { endpointFromActivePort, installedAppCandidates, servingProblem, writeResult } from "./debug-port";

test("the DevToolsActivePort file names the browser endpoint, and nothing else passes", () => {
  expect(endpointFromActivePort("41235\n/devtools/browser/0f5c-11aa\n")).toBe("ws://127.0.0.1:41235/devtools/browser/0f5c-11aa");
  expect(endpointFromActivePort("41235\r\n/devtools/browser/0f5c\r\n")).toBe("ws://127.0.0.1:41235/devtools/browser/0f5c");
  expect(endpointFromActivePort("")).toBeNull();
  expect(endpointFromActivePort("41235\n")).toBeNull();
  expect(endpointFromActivePort("x1\n/devtools/browser/a\n")).toBeNull();
  expect(endpointFromActivePort("41235\n/devtools/page/a\n")).toBeNull();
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

