// The desktop's account and local-file-index calls against the REAL `ragon` binary, not a Node script
// that prints what the test wrote (fake-tests audit rows 102 and 104). Opt in with RAGON_REAL_BIN=<path
// to a ragon>; the release build sets it to the binary it bundles, where a failure here is a failed
// build. RAGON_REAL_DOCS=1 adds the cases that need `ragon-docs` beside it (a release installs it).
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { startStub, type Stub } from "../e2e/real-stub";
import { accountState, runRagon, signOut } from "./account";
import { docsAdd, docsReindex, docsRemove, docsStatus, locate, syncKnowledge } from "./docs";

const RAGON = process.env.RAGON_REAL_BIN ?? "";
const real = RAGON === "" ? describe.skip : describe;
const withDocs = RAGON !== "" && process.env.RAGON_REAL_DOCS === "1" ? describe : describe.skip;

/** A scratch home: the real ragon reads and writes only under it. */
function scratch(): { home: string; env: NodeJS.ProcessEnv } {
  const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-real-")));
  fs.mkdirSync(path.join(home, ".codex"), { recursive: true });
  const env = { ...process.env, HOME: home, USERPROFILE: home, CODEX_HOME: path.join(home, ".codex"), XDG_DATA_HOME: path.join(home, ".local/share"), XDG_CONFIG_HOME: path.join(home, ".config") };
  return { home, env };
}

real("the account the window draws, from the real ragon login status --json", () => {
  // The launcher resolves a node before it runs `login` or `logout` (ragon-rs/src/lib.rs), and stops
  // with "No Ragon node found" where the network has none, as on a build runner. These cases are about
  // what it prints once it has one, so they name a stand-in node (no accounts) instead of finding one.
  let node: Stub;
  beforeAll(async () => {
    node = await startStub("");
  });
  afterAll(() => node.close());
  const scratchWithNode = () => {
    const { home, env } = scratch();
    return { home, env: { ...env, DREAMFERENCE_VLLM_HOST: node.url } as NodeJS.ProcessEnv };
  };

  it("prints every field the window reads, with the types it reads them as", async () => {
    const { env } = scratchWithNode();
    const raw = JSON.parse((await runRagon(RAGON, ["login", "status", "--json"], env)).split("\n").map((l) => l.trim()).filter((l) => l.startsWith("{")).pop()!) as Record<string, unknown>;
    // parseState defaults a missing key (signedIn -> false), so the raw keys are what a rename would break.
    for (const flag of ["reachable", "accounts", "setup", "local", "company", "signedIn", "apiKey"]) {
      expect(typeof raw[flag], `ragon login status --json: ${flag}`).toBe("boolean");
    }
    expect(typeof raw.lang).toBe("string");
    expect(typeof raw.text).toBe("object");
    for (const key of ["WrongCredentials", "NameTaken", "PasswordMismatch", "FieldUsername", "FieldPassword", "FieldConfirmPassword", "SignInTitle"]) {
      expect(typeof (raw.text as Record<string, unknown>)[key], `text.${key}`).toBe("string");
    }
    const state = await accountState(RAGON, "en-US", runRagon, env);
    expect(state.signedIn).toBe(false);
    expect(state.text.FieldUsername).toBeTruthy();
  }, 60_000);

  it("signs out through the real ragon logout when no server runs", async () => {
    const { env } = scratchWithNode();
    const dead = { request: () => Promise.reject(new Error("the server is not running")) };
    await expect(signOut(dead as never, RAGON, runRagon, env)).resolves.toEqual({ ok: true, message: null });
    // And a ragon that does not exist is reported, not swallowed.
    const missing = await signOut(dead as never, path.join(env.HOME!, "no-such-ragon"), runRagon, env);
    expect(missing.ok).toBe(false);
  }, 60_000);
});

withDocs("project knowledge and cited documents, through the real ragon docs", () => {
  it("adds a folder, lists it, finds a cited file, reindexes and removes it", async () => {
    const { home, env } = scratch();
    Object.assign(process.env, { HOME: env.HOME, USERPROFILE: env.HOME, CODEX_HOME: env.CODEX_HOME, XDG_DATA_HOME: env.XDG_DATA_HOME, XDG_CONFIG_HOME: env.XDG_CONFIG_HOME });
    const folder = path.join(home, "notes");
    fs.mkdirSync(folder);
    fs.writeFileSync(path.join(folder, "alpha.md"), "# Alpha\n\nThe quarterly review is on Tuesday.\n");
    await syncKnowledge(RAGON, folder, "probe", 1);
    const status = (await docsStatus(RAGON)) as { collections: { name: string }[] };
    expect(status.collections.map((c) => c.name)).toContain("probe");
    const located = await locate(RAGON, "probe/1");
    expect(path.isAbsolute(located)).toBe(true);
    expect(located.startsWith(folder)).toBe(true);
    await expect(docsReindex(RAGON, "probe")).resolves.toEqual(expect.any(String));
    await expect(docsAdd(RAGON, "relative/folder")).rejects.toThrow("full path");
    await syncKnowledge(RAGON, folder, "probe", 0);
    expect(((await docsStatus(RAGON)) as { collections: { name: string }[] }).collections.map((c) => c.name)).not.toContain("probe");
    await expect(locate(RAGON, "probe/1")).rejects.toThrow();
    await expect(docsRemove(RAGON, "../x")).rejects.toThrow("not a collection");
  }, 120_000);
});
