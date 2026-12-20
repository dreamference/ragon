// Row 110 of the fake-tests audit (the `gh` half): the pull-request tab's commands against the REAL
// GitHub CLI. `prs.test.ts` answers with a Node script that accepts whatever it is given. Here the
// tab runs through a wrapper that hands every call to the real `gh` (RAGON_REAL_GH, else `gh` on
// PATH), pointed at a host that does not exist so nothing reaches GitHub, and keeps gh's stderr: the
// call fails at the network, but not before `gh` has parsed its flags and its `--json` field list,
// and a flag or field that this `gh` does not know is refused there ("unknown flag", "Unknown JSON
// field"). Absent `gh`: skipped, unless RAGON_REQUIRE_REAL=1 (opt-in; no workflow sets it yet), where it fails.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { activity, create, diff, list, review, view } from "./prs";
import { programOnPath } from "./platform";
import { requireReal } from "./real-ragon";

const realGh = process.env.RAGON_REAL_GH?.trim() || programOnPath("gh");
if (!realGh && requireReal()) throw new Error("RAGON_REQUIRE_REAL=1 but no gh was found (RAGON_REAL_GH or PATH)");
const scriptOnly = process.platform === "win32";

const REFUSED = /unknown (flag|shorthand flag|command)|Unknown JSON field|accepts \d+ arg|requires? .*arg|invalid argument|flag needs an argument/i;

describe.skipIf(!realGh || scriptOnly)("the pull-request tab against the real gh", () => {
  let dir = "";
  let log = "";
  const saved: Record<string, string | undefined> = {};
  const set = (name: string, value: string) => {
    saved[name] = process.env[name];
    process.env[name] = value;
  };

  beforeEach(() => {
    dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-prs-real-")));
    log = path.join(dir, "gh-stderr.txt");
    const wrapper = path.join(dir, "gh");
    fs.writeFileSync(wrapper, `#!/usr/bin/env node
const { spawnSync } = require("child_process");
const run = spawnSync(${JSON.stringify(realGh)}, process.argv.slice(2), { encoding: "utf8", env: process.env });
require("fs").appendFileSync(${JSON.stringify(log)}, "gh " + process.argv.slice(2).join(" ").slice(0, 200) + "\\n" + (run.stderr || "") + "\\n");
process.stdout.write(run.stdout || "");
process.stderr.write(run.stderr || "");
process.exit(run.status ?? 1);
`);
    fs.chmodSync(wrapper, 0o755);
    execFileSync("git", ["init", "-q", dir], { stdio: "ignore" });
    set("RAGON_GH", wrapper);
    // A host that does not resolve, a token for it, and a repository on it: gh parses, then fails to connect.
    set("GH_HOST", "ghe.invalid");
    set("GH_ENTERPRISE_TOKEN", "not-a-token");
    set("GH_REPO", "ghe.invalid/owner/repo");
    set("GH_CONFIG_DIR", path.join(dir, "gh-config"));
  });
  afterEach(() => {
    for (const [name, value] of Object.entries(saved)) {
      if (value === undefined) delete process.env[name];
      else process.env[name] = value;
    }
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it("every command the tab runs is one this gh accepts: its flags, its --json field lists, its arguments", async () => {
    const calls: Promise<unknown>[] = [
      list(dir, "review"),
      list(dir, "mine"),
      list(dir, "open"),
      view(dir, 12),
      diff(dir, 12),
      review(dir, 12, "approve", ""),
      review(dir, 12, "comment", "Looks good"),
      review(dir, 12, "request-changes", "Please fix"),
      activity(dir, 12),
      create(dir, { title: "Retry", body: "Details", base: "main", draft: true }),
    ];
    await Promise.allSettled(calls);
    const seen = fs.readFileSync(log, "utf8");
    // Every call reached gh (the wrapper logged ten command lines) and none was refused at parsing.
    expect(seen.split("\n").filter((line) => line.startsWith("gh ")).length).toBe(calls.length);
    expect(seen.match(REFUSED)?.[0] ?? null, seen).toBeNull();
  }, 120_000);

  it("is a check that can fail: this gh refuses a field it does not have", () => {
    const run = (field: string) => {
      try {
        execFileSync(realGh as string, ["pr", "list", "--json", field], { cwd: dir, encoding: "utf8", stdio: "pipe", timeout: 30_000 });
        return "";
      } catch (error) {
        return String((error as { stderr?: unknown }).stderr);
      }
    };
    expect(run("nosuchfield")).toMatch(REFUSED);
    expect(run("number")).not.toMatch(REFUSED);
  }, 60_000);
});
