/**
 * T8 contract: `egress-run.mjs` is the runner `ragon-admin audit egress --ide` starts
 * (`dreamference/audit/ide_editor_session.py`, `IDE_RUNNER`). It must read every variable the audit
 * sets, write the result file even when it cannot run, and download nothing.
 */
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, expect, test } from "vitest";

const runner = new URL("./egress-run.mjs", import.meta.url).pathname;
const session = new URL("../../../../dreamference/audit/ide_editor_session.py", import.meta.url).pathname;
const egressSuite = new URL("./suite/egress.cjs", import.meta.url).pathname;

let dir: string;
beforeEach(() => {
  dir = mkdtempSync(path.join(os.tmpdir(), "ragon-egress-run-"));
});
afterEach(() => rmSync(dir, { recursive: true, force: true }));

const audit = () => ({
  RAGON_IDE_AUDIT_RAGON: "/opt/ragon/bin/ragon",
  RAGON_IDE_AUDIT_WORKSPACE: dir,
  RAGON_IDE_AUDIT_USER_DATA_DIR: path.join(dir, "user"),
  RAGON_IDE_AUDIT_EXTENSIONS_DIR: path.join(dir, "ext"),
  RAGON_IDE_AUDIT_PROMPT: "Say hello.",
  RAGON_IDE_AUDIT_RESULT: path.join(dir, "result.json"),
});

test("the runner reads every variable the audit's session sets", () => {
  const python = readFileSync(session, "utf8");
  const names = [...python.matchAll(/^IDE_ENV_\w+: Final\[str\] = "(RAGON_IDE_AUDIT_\w+)"/gm)].map((m) => m[1]);
  expect(names.length).toBe(6);
  const source = readFileSync(runner, "utf8") + readFileSync(egressSuite, "utf8");
  for (const name of names) expect(source).toContain(name);
  expect(python).toContain('IDE_RUNNER: Final[str] = "ide/vscode/test/e2e/egress-run.mjs"');
});

test("with no cached editor it downloads nothing, writes the result and exits non-zero", () => {
  const run = spawnSync(process.execPath, [runner], {
    env: { PATH: process.env.PATH, ...audit(), RAGON_VSCODE_TEST_CACHE: path.join(dir, "empty-cache") },
    encoding: "utf8",
  });
  expect(run.status).toBe(3);
  expect(run.stderr).toContain("no cached VS Code");
  expect(JSON.parse(readFileSync(audit().RAGON_IDE_AUDIT_RESULT, "utf8"))).toEqual({ replied: false });
});

test("a missing variable is a usage error, not a run", () => {
  const { RAGON_IDE_AUDIT_PROMPT: _prompt, ...rest } = audit();
  const run = spawnSync(process.execPath, [runner], { env: { PATH: process.env.PATH, ...rest }, encoding: "utf8" });
  expect(run.status).toBe(2);
  expect(run.stderr).toContain("RAGON_IDE_AUDIT_PROMPT");
});
