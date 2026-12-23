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
import { type DocsCollection, docsAdd, docsReindex, docsRemove, docsStatus, locate, syncKnowledge } from "./docs";
import { knowledgeCollection, knowledgeFolder } from "./knowledge";
import { realRagonDocs, requireRealDocs, withCleanDocsHome } from "./real-ragon";
import { binName, readConfigFromRealAppServer, writeBin } from "../e2e/node-bin";

const RAGON = process.env.RAGON_REAL_BIN ?? "";
if (RAGON === "" && requireRealDocs()) {
  throw new Error("RAGON_REAL_DOCS=1 requires RAGON_REAL_BIN");
}
const RAGON_DOCS = RAGON !== "" ? realRagonDocs(RAGON) : null;
const real = RAGON === "" ? describe.skip : describe;
const withDocs = RAGON !== "" && RAGON_DOCS !== null && process.env.RAGON_REAL_DOCS === "1" ? describe : describe.skip;

async function waitForIndexed(ragon: string, name: string, expectedIndexed: number, timeoutMs = 30_000): Promise<DocsCollection> {
  const deadline = Date.now() + timeoutMs;
  let last: unknown = null;
  while (Date.now() < deadline) {
    const status = await docsStatus(ragon);
    last = status;
    const hit = status.collections.find((c) => c.name === name);
    if (hit && hit.counts.indexed === expectedIndexed && hit.counts.pending === 0 && hit.last_status === "ok") {
      return hit;
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  throw new Error(`timed out waiting for collection ${name} to reach indexed=${expectedIndexed}: ${JSON.stringify(last)}`);
}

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
  it("adds a folder, lists it, finds a cited file, reindexes and removes it without touching source files", async () => {
    await withCleanDocsHome(RAGON_DOCS as string, async (home, codexHome) => {
      // Settings › Your documents: docsAdd, docsStatus, locate, docsReindex and docsRemove.
      const notes = path.join(home, "notes");
      fs.mkdirSync(notes);
      const alpha = path.join(notes, "alpha.md");
      const alphaText = "# Alpha\n\nThe quarterly review is on Tuesday.\n";
      fs.writeFileSync(alpha, alphaText);

      await expect(docsAdd(RAGON, notes)).resolves.toContain("Added `notes`");
      const indexedNotes = await waitForIndexed(RAGON, "notes", 1);
      expect(indexedNotes.root).toBe(fs.realpathSync.native(notes));
      expect(indexedNotes.counts.documents).toBe(1);
      expect(await locate(RAGON, "notes/1")).toBe(fs.realpathSync.native(alpha));

      const extra = path.join(notes, "extra.md");
      fs.writeFileSync(extra, "# Extra\n\nAdded before rebuild.\n");
      await expect(docsReindex(RAGON, "notes")).resolves.toEqual(expect.any(String));
      await waitForIndexed(RAGON, "notes", 2);
      await expect(docsAdd(RAGON, "relative/folder")).rejects.toThrow("full path");

      await expect(docsRemove(RAGON, "notes")).resolves.toContain("Removed `notes`");
      expect((await docsStatus(RAGON)).collections.map((c) => c.name)).not.toContain("notes");
      await expect(locate(RAGON, "notes/1")).rejects.toThrow();
      expect(fs.readFileSync(alpha, "utf8")).toBe(alphaText);
      expect(fs.existsSync(extra)).toBe(true);

      // Project Knowledge ($CODEX_HOME/projects/<id>/knowledge): syncKnowledge create, update and 0-file removal.
      const kFolder = knowledgeFolder(codexHome, "proj-1");
      const probe = knowledgeCollection("proj-1");
      fs.mkdirSync(kFolder, { recursive: true });
      const kAlpha = path.join(kFolder, "alpha.md");
      fs.writeFileSync(kAlpha, alphaText);

      await syncKnowledge(RAGON, kFolder, probe, 1);
      const status = await docsStatus(RAGON);
      expect(status.collections.map((c) => c.name)).toContain(probe);
      await waitForIndexed(RAGON, probe, 1);
      const located = await locate(RAGON, `${probe}/1`);
      expect(path.isAbsolute(located)).toBe(true);
      expect(located).toBe(fs.realpathSync.native(kAlpha));

      await syncKnowledge(RAGON, kFolder, probe, 0);
      expect((await docsStatus(RAGON)).collections.map((c) => c.name)).not.toContain(probe);
      await expect(locate(RAGON, `${probe}/1`)).rejects.toThrow();
      await expect(docsRemove(RAGON, "../x")).rejects.toThrow("not a collection");
      expect(fs.readFileSync(kAlpha, "utf8")).toBe(alphaText);
    });
  }, 120_000);
});

describe("readConfigFromRealAppServer isolation and failure reporting", () => {
  it("passes DREAMFERENCE_VLLM_HOST and the isolated scratch home to the spawned app-server", async () => {
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-cfg-read-")));
    const binDir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-cfg-bin-"));
    const savedHost = process.env.DREAMFERENCE_VLLM_HOST;
    const savedNode = process.env.DREAMFERENCE_RAGON_NODE;
    try {
      process.env.DREAMFERENCE_VLLM_HOST = "http://127.0.0.1:1";
      process.env.DREAMFERENCE_RAGON_NODE = "ambient-node";
      const fake = path.join(binDir, binName("ragon"));
      writeBin(
        fake,
        [
          "#!/usr/bin/env node",
          'const path = require("node:path");',
          'const readline = require("node:readline");',
          'const expectedCodex = path.join(process.env.HOME || "", ".ragon");',
          "if (process.argv[2] !== 'app-server') { process.stderr.write('unexpected subcommand'); process.exit(2); }",
          "if (process.env.DREAMFERENCE_VLLM_HOST !== 'http://127.0.0.1:43210') { process.stderr.write('missing fixture DREAMFERENCE_VLLM_HOST'); process.exit(3); }",
          "if (process.env.CODEX_HOME !== expectedCodex) { process.stderr.write('unisolated CODEX_HOME'); process.exit(4); }",
          "if (process.env.DREAMFERENCE_RAGON_NODE) { process.stderr.write('leaked DREAMFERENCE_RAGON_NODE'); process.exit(5); }",
          'const rl = readline.createInterface({ input: process.stdin });',
          'rl.on("line", (line) => {',
          "  const msg = JSON.parse(line);",
          '  if (msg.id === 1) process.stdout.write(JSON.stringify({ id: 1, result: {} }) + "\\n");',
          '  if (msg.id === 2) process.stdout.write(JSON.stringify({ id: 2, result: { config: { approval_policy: "never" } } }) + "\\n");',
          "});",
          "",
        ].join("\n"),
      );
      const config = await readConfigFromRealAppServer(fake, home, "http://127.0.0.1:43210", 5_000);
      expect(config.approval_policy).toBe("never");
    } finally {
      if (savedHost === undefined) delete process.env.DREAMFERENCE_VLLM_HOST;
      else process.env.DREAMFERENCE_VLLM_HOST = savedHost;
      if (savedNode === undefined) delete process.env.DREAMFERENCE_RAGON_NODE;
      else process.env.DREAMFERENCE_RAGON_NODE = savedNode;
      fs.rmSync(home, { recursive: true, force: true });
      fs.rmSync(binDir, { recursive: true, force: true });
    }
  });

  it("surfaces spawn errors and early app-server exits instead of timing out", async () => {
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-cfg-err-")));
    const binDir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-cfg-errbin-"));
    try {
      await expect(
        readConfigFromRealAppServer(path.join(binDir, "missing-ragon-binary"), home, "http://127.0.0.1:9", 5_000),
      ).rejects.toThrow(/failed to spawn app-server.*ENOENT/);

      const dying = path.join(binDir, binName("ragon-dying"));
      writeBin(
        dying,
        [
          "#!/usr/bin/env node",
          'process.stderr.write("model endpoint unreachable\\n");',
          "process.exit(1);",
          "",
        ].join("\n"),
      );
      await expect(
        readConfigFromRealAppServer(dying, home, "http://127.0.0.1:9", 5_000),
      ).rejects.toThrow(/app-server exited \(code 1\) before answering config\/read: model endpoint unreachable/);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
      fs.rmSync(binDir, { recursive: true, force: true });
    }
  });
});

real("config/read through the real ragon app-server on a scratch CODEX_HOME", () => {
  it("reports approval_policy written to config.toml and does not report a misspelled key", async () => {
    const stub = await startStub("pong");
    const homeOk = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-real-cfg-ok-")));
    const homeBad = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-real-cfg-bad-")));
    try {
      fs.mkdirSync(path.join(homeOk, ".ragon"), { recursive: true });
      fs.writeFileSync(path.join(homeOk, ".ragon", "config.toml"), 'approval_policy = "never"\n');
      const okConfig = await readConfigFromRealAppServer(RAGON, homeOk, stub.url, 30_000);
      expect(okConfig.approval_policy).toBe("never");

      fs.mkdirSync(path.join(homeBad, ".ragon"), { recursive: true });
      fs.writeFileSync(path.join(homeBad, ".ragon", "config.toml"), 'approval_policy_broken = "never"\n');
      const badConfig = await readConfigFromRealAppServer(RAGON, homeBad, stub.url, 30_000);
      expect(badConfig.approval_policy).not.toBe("never");
    } finally {
      await stub.close();
      fs.rmSync(homeOk, { recursive: true, force: true });
      fs.rmSync(homeBad, { recursive: true, force: true });
    }
  }, 60_000);
});
