/**
 * The real-editor runner `run.mjs` and the cached-build filter it shares with `egress-run.mjs`,
 * exercised as subprocesses and a plain module: no display, no download, nothing left in TMPDIR.
 */
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, expect, test } from "vitest";
// @ts-expect-error plain ESM helper without declarations
import { cachedBuild } from "./cached-build.mjs";

const runner = new URL("./run.mjs", import.meta.url).pathname;

let dir: string;
beforeEach(() => {
  dir = mkdtempSync(path.join(os.tmpdir(), "ragon-run-test-"));
});
afterEach(() => rmSync(dir, { recursive: true, force: true }));

const offline = () => {
  const file = path.join(dir, "offline.cjs");
  writeFileSync(file, OFFLINE);
  return file;
};

const leftovers = (tmp: string) => readdirSync(tmp).filter((n) => /^ragon-vscode-(e2e|standin)-/.test(n));

/** Preloaded into the runner: every https request fails at once, as it does on an offline box. */
const OFFLINE = `
const https = require("node:https");
const { EventEmitter } = require("node:events");
const refuse = () => {
  const req = new EventEmitter();
  req.end = () => req;
  req.destroy = () => req;
  setImmediate(() => req.emit("error", Object.assign(new Error("connect ECONNREFUSED 127.0.0.1:443"), { code: "ECONNREFUSED" })));
  return req;
};
https.get = refuse;
https.request = refuse;
`;

function run(env: Record<string, string>) {
  const tmp = path.join(dir, "tmp");
  mkdirSync(tmp, { recursive: true });
  const result = spawnSync(process.execPath, [runner], {
    env: { PATH: process.env.PATH ?? "", TMPDIR: tmp, ...env },
    encoding: "utf8",
    timeout: 120_000,
  });
  return { result, tmp };
}

test("with no display it exits 2, says why and leaves no temp folder", () => {
  const { result, tmp } = run({ RAGON_VSCODE_TEST_CACHE: path.join(dir, "cache") });
  expect(result.status).toBe(2);
  expect(result.stderr).toContain("no display");
  expect(leftovers(tmp)).toEqual([]);
});

test("offline with an empty cache it skips with exit 0 and removes both throwaway folders", () => {
  const { result, tmp } = run({
    DISPLAY: ":99",
    RAGON_VSCODE_TEST_CACHE: path.join(dir, "empty-cache"),
    NODE_OPTIONS: `--require ${offline()}`,
  });
  expect(result.stderr).not.toContain("rmSync is not defined");
  expect(result.stdout).toContain("SKIPPED");
  expect(result.status).toBe(0);
  expect(leftovers(tmp)).toEqual([]);
}, 150_000);

test("the cached build is the newest complete one of this architecture", () => {
  const cache = path.join(dir, "cache");
  const make = (name: string, files: string[]) => {
    mkdirSync(path.join(cache, name), { recursive: true });
    for (const f of files) writeFileSync(path.join(cache, name, f), "");
  };
  expect(cachedBuild(path.join(dir, "missing"))).toBeUndefined();
  const arch = process.arch;
  make(`vscode-linux-${arch}-1.96.0`, ["is-complete", "code"]);
  make(`vscode-linux-${arch}-1.99.0`, ["code"]); // interrupted extraction: no marker
  make(`vscode-linux-${arch}-2.00.0`, ["is-complete"]); // no executable
  make("vscode-linux-other-9.0.0", ["is-complete", "code"]); // foreign architecture
  make(`vscode-win32-${arch}-9.0.0`, ["is-complete", "code"]);
  expect(cachedBuild(cache)).toBe(`vscode-linux-${arch}-1.96.0`);
  make(`vscode-linux-${arch}-1.97.0`, ["is-complete", "code"]);
  expect(cachedBuild(cache)).toBe(`vscode-linux-${arch}-1.97.0`);
});
