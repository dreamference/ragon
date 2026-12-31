// A sign-in shared with a terminal and the editor (signin-follow.ts): what a change made elsewhere does to
// this host's server and windows, read from the launcher's status and from real files in a home folder.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { parseState, type AccountState } from "./account";
import { SignInFollower, watchFolder, type FollowHost } from "./signin-follow";

const ALPHA = "BA78-16BF-8F01-CFEA-4141";
const BETA = "0F0F-0F0F-0F0F-0F0F-0F0F";
const status = (more: object = {}): AccountState => parseState(JSON.stringify({ reachable: true, accounts: true, setup: false, local: false, signedIn: false, user: null, apiKey: false, error: null, ...more }));
const ANN = status({ signedIn: true, user: "ann", fingerprint: ALPHA });
const KEY = status({ apiKey: true, apiKeyId: "k1", fingerprint: ALPHA });
const OUT = status();

let home: string;
beforeEach(() => { home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-follow-")); });
afterEach(() => fs.rmSync(home, { recursive: true, force: true }));
const store = (file: "auth.json" | "primary.json", there = true) => (there ? fs.writeFileSync(path.join(home, file), "{}") : fs.rmSync(path.join(home, file), { force: true }));

/** A host that writes down what it was told, in order. */
function host(first: AccountState, more: Partial<FollowHost> = {}) {
  const told: string[] = [];
  const now = { state: first };
  const follower = new SignInFollower({
    server: { request: async (method) => { told.push(method); return {}; } },
    home: () => home,
    load: async () => now.state,
    ended: () => void told.push("ended"),
    stopServer: async () => { await Promise.resolve(); told.push("stopped"); },
    restart: () => void told.push("restart"),
    refresh: () => void told.push("refresh"),
    ...more,
  });
  return { told, follower, reads: (state: AccountState) => { now.state = state; return follower.changed(); }, opens: () => follower.read(Promise.resolve(now.state)) };
}
const AGAIN = ["ended", "stopped", "restart"];

describe("a change of the sign-in made elsewhere", () => {
  beforeEach(() => { store("auth.json"); store("primary.json"); });

  it.each([
    ["another primary", ANN, status({ signedIn: true, user: "ann", fingerprint: BETA })],
    ["another person at the same primary", ANN, status({ signedIn: true, user: "bob", fingerprint: ALPHA })],
    ["an API key in place of an account", ANN, KEY],
    ["an account in place of an API key", KEY, ANN],
    ["another API key", KEY, status({ apiKey: true, apiKeyId: "k2", fingerprint: ALPHA })],
    ["a sign-in where nobody was", OUT, ANN],
    ["another primary that does not answer now", ANN, status({ reachable: false, signedIn: true, user: "ann", fingerprint: BETA, error: "beta does not answer" })],
    ["a first primary that was confirmed", OUT, status({ fingerprint: ALPHA })],
    ["a first primary without accounts", status({ accounts: false }), status({ accounts: false, fingerprint: ALPHA })],
    ["a primary without accounts", ANN, status({ accounts: false, fingerprint: BETA })],
  ])("starts the server again for %s", async (_what, before, after) => {
    const { told, opens, reads } = host(before);
    await opens();
    expect(told).toEqual([]);
    await reads(after);
    expect(told).toEqual(AGAIN);
    await reads(after);
    expect(told).toEqual(AGAIN);
  });

  it("starts it again whichever reading sees the change first", async () => {
    const { told, opens, follower } = host(ANN);
    await opens();
    await follower.read(Promise.resolve(status({ signedIn: true, user: "bob", fingerprint: ALPHA })));
    expect(told).toEqual(AGAIN);
  });

  it.each([
    ["every primary answers", OUT],
    ["none is chosen among several", status({ reachable: false, error: "Several Ragon nodes are on this network" })],
    ["the primary is away", status({ reachable: false, error: "alpha does not answer" })],
  ])("signs the server out when the credential is gone and %s", async (_when, after) => {
    const { told, opens, reads } = host(ANN);
    await opens();
    store("auth.json", false);
    store("primary.json", false);
    await reads(after);
    expect(told).toEqual(["ended", "account/logout", "refresh"]);
    await reads(after);
    expect(told).toHaveLength(3);
  });

  it("starts it again when a primary without accounts is signed out of", async () => {
    const { told, opens, reads } = host(status({ accounts: false, fingerprint: ALPHA }));
    await opens();
    store("primary.json", false);
    await reads(status({ reachable: false, error: "Several Ragon nodes are on this network" }));
    expect(told).toEqual([]); // The credential file of an older Ragon is still there: nothing is known.
    store("auth.json", false);
    await reads(status({ reachable: false, error: "Several Ragon nodes are on this network" }));
    expect(told).toEqual(AGAIN);
  });

  it("does nothing for a renewed token, or while the stored sign-in cannot be read", async () => {
    const { told, opens, reads } = host(ANN);
    await opens();
    await reads(ANN);
    await reads(status({ reachable: false, error: "alpha does not answer" }));
    await reads(status({ reachable: false, signedIn: true, user: "ann", fingerprint: ALPHA, error: "alpha does not answer" }));
    await reads(status({ signedIn: true, user: "ann" }));
    expect(told).toEqual([]);
  });

  it("reports nothing twice when the server is slow to stop and its windows read meanwhile", async () => {
    let release = () => {};
    const stopping = new Promise<void>((resolve) => { release = resolve; });
    const told: string[] = [];
    const { opens, reads, follower } = host(ANN, { stopServer: () => { told.push("stop"); return stopping; }, restart: () => void told.push("restart") });
    await opens();
    const next = status({ signedIn: true, user: "bob", fingerprint: ALPHA });
    const following = reads(next);
    await Promise.resolve();
    await follower.read(Promise.resolve(next));
    release();
    await following;
    expect(told).toEqual(["stop", "restart"]);
  });
});

describe("what this host does itself", () => {
  beforeEach(() => { store("auth.json"); store("primary.json"); });
  const bob = status({ signedIn: true, user: "bob", fingerprint: BETA });

  it("is not followed, while it runs and afterwards", async () => {
    const { told, opens, reads, follower } = host(ANN);
    await opens();
    await follower.own(async () => { await reads(bob); }, () => "taken");
    await reads(bob);
    expect(told).toEqual([]);
    await reads(ANN);
    expect(told).toEqual(AGAIN);
  });

  it("does not sign out of a primary without accounts that was just taken", async () => {
    const { told, opens, reads, follower } = host(ANN);
    await opens();
    await follower.own(async () => {}, () => "taken");
    await reads(status({ accounts: false, fingerprint: BETA }));
    expect(told).toEqual([]);
  });

  it("makes a reading that began before it count for nothing", async () => {
    const { told, opens, reads, follower } = host(ANN);
    await opens();
    let answer: (state: AccountState) => void = () => {};
    const old = follower.read(new Promise((resolve) => { answer = resolve; }));
    await follower.own(async () => {}, () => "taken");
    await reads(bob);
    answer(ANN);
    await old;
    await reads(bob);
    expect(told).toEqual([]);
  });

  it("learns the cluster of a sign-in made here without starting again", async () => {
    const { told, opens, reads, follower } = host(OUT);
    await opens();
    await follower.own(async () => {}, () => ({ user: "ann" }));
    await reads(ANN);
    expect(told).toEqual([]);
    await reads(bob);
    expect(told).toEqual(AGAIN);
  });

  it("changes nothing when it was refused", async () => {
    const { told, opens, reads, follower } = host(ANN);
    await opens();
    await follower.own(async () => {}, () => null);
    await reads(ANN);
    expect(told).toEqual([]);
    await reads(bob);
    expect(told).toEqual(AGAIN);
  });

  it("covers a sign-in that the server finishes by itself", async () => {
    let waiting = true;
    const { told, opens, reads, follower } = host(OUT, { signingIn: () => waiting });
    await opens();
    await reads(ANN);
    waiting = false;
    follower.leave("taken");
    await reads(ANN);
    expect(told).toEqual([]);
  });
});

it("sees both files change in a home folder that appeared later", async () => {
  const real = path.join(home, "later");
  let asked = 0;
  const follower = new SignInFollower({ server: { request: async () => ({}) }, home: () => real, load: async () => { asked += 1; return OUT; } });
  follower.arm();
  fs.mkdirSync(real);
  for (const file of ["primary.json", "auth.json"]) {
    const before = asked;
    const seen = follower.watch(real, watchFolder, 20);
    try {
      // An event right after the watch began can go unseen on macOS, so the file is written until one is read.
      for (let i = 0; i < 200 && asked === before; i++) {
        fs.writeFileSync(path.join(real, file), String(i));
        await new Promise((resolve) => setTimeout(resolve, 40));
      }
    } finally {
      seen.close();
    }
    expect(asked, file).toBeGreaterThan(before);
  }
});

it("follows a home folder that was removed and made again (#6634)", async () => {
  const real = path.join(home, "replaced");
  fs.mkdirSync(real);
  let asked = 0;
  const follower = new SignInFollower({ server: { request: async () => ({}) }, home: () => real, load: async () => { asked += 1; return OUT; } });
  follower.arm();
  fs.rmSync(real, { recursive: true });
  fs.mkdirSync(real);
  // Nobody calls arm again: the follower notices by itself, and reads what it may have missed.
  for (let i = 0; i < 100 && asked === 0; i++) await new Promise((resolve) => setTimeout(resolve, 40));
  expect(asked, "read after the folder came back").toBeGreaterThan(0);
  await new Promise((resolve) => setTimeout(resolve, 600));
  const before = asked;
  for (let i = 0; i < 100 && asked === before; i++) {
    fs.writeFileSync(path.join(real, "auth.json"), String(i));
    await new Promise((resolve) => setTimeout(resolve, 40 + (i % 10 === 9 ? 400 : 0)));
  }
  expect(asked, "the new folder is watched").toBeGreaterThan(before);
});
