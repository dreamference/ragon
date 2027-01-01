// The desktop's account and local-file-index calls against the REAL `ragon` binary, not a Node script
// that prints what the test wrote (fake-tests audit rows 102 and 104). Opt in with RAGON_REAL_BIN=<path
// to a ragon>; the release build sets it to the binary it bundles, where a failure here is a failed
// build. RAGON_REAL_DOCS=1 adds the cases that need `ragon-docs` beside it (a release installs it).
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { startStub, type Stub } from "../e2e/real-stub";
import { startPrimary, type Primary } from "../e2e/replaced-primary";
import { accountState, runRagon, signOut } from "./account";
import { takePrimary } from "./primary";
import { type DocsCollection, docsAdd, docsReindex, docsRemove, docsStatus, locate, syncKnowledge } from "./docs";
import { knowledgeCollection, knowledgeFolder } from "./knowledge";
import { docsIndexes, realRagonDocs, removeHome, requireRealDocs, withCleanDocsHome, withCleanHome } from "./real-ragon";
import { binName, readConfigFromRealAppServer, writeBin } from "../e2e/node-bin";

const RAGON = process.env.RAGON_REAL_BIN ?? "";
if (RAGON === "" && requireRealDocs()) {
  throw new Error("RAGON_REAL_DOCS=1 requires RAGON_REAL_BIN");
}
const RAGON_DOCS = RAGON !== "" ? realRagonDocs(RAGON) : null;
const real = RAGON === "" ? describe.skip : describe;
const withDocs = RAGON !== "" && RAGON_DOCS !== null && process.env.RAGON_REAL_DOCS === "1" && docsIndexes(RAGON_DOCS) ? describe : describe.skip;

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

// Tracker #1108: one pin store behind the terminal, this app and the editor extension. The app-server
// is what both windows start; the status and the answer are what their question is drawn from.
real("a primary's certificate, from the first connect to a replaced primary", () => {
  it.skipIf(process.platform === "win32")("is confirmed once, renewed silently, and asked about once when another primary holds the name", async () => {
    const { home, env: base } = scratch();
    const at = (primary: Primary) => ({ ...base, CODEX_HOME: path.join(home, ".ragon"), LANG: "en_US.UTF-8", LANGUAGE: "en", DREAMFERENCE_VLLM_HOST: primary.url }) as NodeJS.ProcessEnv;
    const status = (primary: Primary) => accountState(RAGON, "en-US", runRagon, at(primary));
    fs.mkdirSync(path.join(home, ".ragon"));
    const QUESTION = /\[y\/N\]/g;
    /** `ragon login` at a terminal (util-linux `script`), its question answered. Not spawnSync: this process serves the primary. */
    const atTerminal = async (primary: Primary, answer: string) => {
      const terminal = spawn("script", ["-qec", `'${RAGON}' login`, "/dev/null"], { env: at(primary), timeout: 60_000 });
      let said = "";
      terminal.stdout.on("data", (chunk) => {
        const before = said.includes("[y/N]");
        said += String(chunk);
        if (!before && said.includes("[y/N]")) terminal.stdin.write(`${answer}\n`);
      });
      return { code: await new Promise<number | null>((resolve) => terminal.once("close", resolve)), said };
    };

    /** The window's answer to its question: the id and the certificate as they were shown. */
    const take = (shown: { id: string; certificate: string }) =>
      takePrimary(RAGON, { choice: shown.id, certificate: shown.certificate, replaces: null }, null, "en-US", undefined, at(primary));

    // Nothing starts at a primary nobody confirmed. Then a connect, a second one, and one after a
    // renewal by the same authority.
    let primary = await startPrimary(path.join(home, "first"), "t-first");
    await expect(readConfigFromRealAppServer(RAGON, home, primary.url)).rejects.toThrow(/exited[^]*Confirm t-first/);
    const first = (await status(primary)).firstTrust;
    expect(first).toMatchObject({ name: "t-first", id: "t-first" });
    expect(await take({ ...first!, certificate: "0".repeat(64) })).toMatchObject({ ok: false });
    expect(await status(primary)).toMatchObject({ firstTrust: first });
    expect(await take(first!)).toMatchObject({ ok: true });
    expect(await status(primary)).toMatchObject({ reachable: true, firstTrust: null, replaced: null });
    await readConfigFromRealAppServer(RAGON, home, primary.url);
    expect(await status(primary)).toMatchObject({ reachable: true, replaced: null });
    await readConfigFromRealAppServer(RAGON, home, primary.url);
    await primary.close();
    primary = await startPrimary(path.join(home, "first"), "t-first");
    await readConfigFromRealAppServer(RAGON, home, primary.url);
    expect((await status(primary)).replaced).toBeNull();
    await primary.close();

    // Another primary at the name: the app-server ends at once and says so, the window has its question.
    primary = await startPrimary(path.join(home, "second"), "t-second");
    try {
      const before = Date.now();
      await expect(readConfigFromRealAppServer(RAGON, home, primary.url)).rejects.toThrow(/exited[^]*localhost was replaced/);
      expect(Date.now() - before).toBeLessThan(30_000);
      const asked = (await status(primary)).replaced;
      expect(asked).toMatchObject({ name: "t-second", id: "t-second" });

      // The terminal asks the same, once; a no changes nothing.
      if (process.platform === "linux") {
        const { said, code } = await atTerminal(primary, "n");
        expect(said.match(QUESTION), said).toHaveLength(1);
        expect(code).not.toBe(0);
        expect((await status(primary)).replaced).toEqual(asked);
      }

      // Another certificate than the one shown is not trusted; the one shown is, for every client.
      expect(await take({ ...asked!, certificate: "0".repeat(64) })).toMatchObject({ ok: false });
      expect((await status(primary)).replaced).toEqual(asked);
      expect(await take(asked!)).toMatchObject({ ok: true });
      expect(await status(primary)).toMatchObject({ reachable: true, replaced: null });
      await readConfigFromRealAppServer(RAGON, home, primary.url);

      // Replaced once more, and a yes at the terminal: one question, and none in any client afterwards.
      if (process.platform === "linux") {
        await primary.close();
        primary = await startPrimary(path.join(home, "third"), "t-third");
        expect((await atTerminal(primary, "y")).said.match(QUESTION)).toHaveLength(1);
        expect((await atTerminal(primary, "n")).said).not.toMatch(QUESTION);
        expect(await status(primary)).toMatchObject({ reachable: true, replaced: null });
        await readConfigFromRealAppServer(RAGON, home, primary.url);
      }
    } finally {
      await primary.close();
    }
  }, 300_000);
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

describe("the clean-up of a scratch home", () => {
  /** A program that, like a late `ragon desk look-hook`, makes the look folder and its lock again and again for `ms`. */
  async function lateWriter(home: string, ms: number) {
    const script = `const fs = require("fs"), desk = process.argv[1], end = Date.now() + ${ms};
      (function again() {
        try { fs.mkdirSync(desk + "/look", { recursive: true }); fs.writeFileSync(desk + "/look.lock", ""); } catch {}
        if (Date.now() < end) setTimeout(again, 5); else process.exit(0);
      })();
      console.log("writing");`;
    const child = spawn(process.execPath, ["-e", script, path.join(home, ".ragon", "desk")], { stdio: ["ignore", "pipe", "inherit"] });
    const ended = new Promise<void>((resolve) => child.once("close", () => resolve()));
    await new Promise<void>((resolve) => child.stdout.once("data", () => resolve()));
    return { child, ended };
  }

  it("outlasts a program that still writes into it after the body ended (#4708)", async () => {
    let home = "";
    let ended = Promise.resolve();
    await withCleanHome(async (scratch) => {
      home = scratch;
      ({ ended } = await lateWriter(scratch, 1_500));
    });
    expect(fs.existsSync(home)).toBe(false);
    await ended;
    expect(fs.existsSync(home), "nothing made it again").toBe(false);
  }, 60_000); // Above the 30 s that `removeHome` may take.

  it("fails when the home does not stay away within the limit (#4708)", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-real-"));
    const { child, ended } = await lateWriter(home, 60_000);
    try {
      await expect(removeHome(home, { limitMs: 1_000 })).rejects.toThrow("could not be removed in 1000 ms");
    } finally {
      child.kill("SIGKILL");
      await ended;
      await removeHome(home);
    }
  }, 60_000); // Above the 30 s that `removeHome` may take in the end.

  it("fails when the limit comes before the home has stayed away long enough", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-real-"));
    await expect(removeHome(home, { quietMs: 2_000, limitMs: 200 })).rejects.toThrow("could not be removed in 200 ms");
    expect(fs.existsSync(home)).toBe(false);
  });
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

  it("#5218 surfaces spawn errors and early app-server exits instead of timing out", async () => {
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
          // Model a fixture whose startup is delayed by concurrent native suites.
          'setTimeout(() => { process.stderr.write("model endpoint unreachable\\n"); process.exitCode = 1; }, 6_000);',
          "",
        ].join("\n"),
      );
      await expect(
        readConfigFromRealAppServer(dying, home, "http://127.0.0.1:9", 15_000),
      ).rejects.toThrow(/app-server exited \(code 1\) before answering config\/read: model endpoint unreachable/);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
      fs.rmSync(binDir, { recursive: true, force: true });
    }
  }, 30_000);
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
