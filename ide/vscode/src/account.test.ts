// The panel's account gate (account.ts; specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §6) against
// `ragon web`'s conformance cases for the account messages (ragon-rs/web/vectors/account.json), a
// stand-in child that records the host's own requests and a stand-in `ragon` that records its
// arguments. A sentinel password checks that it reaches nothing but the sign-in request's body.

import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { describe, expect, it, vi } from "vitest";
import { accountView, isGate } from "../../../desktop/ui/src/account";
import { startPrimary, type Primary } from "../../../desktop/electron/e2e/replaced-primary";
import { NAME_TAKEN, UNREACHABLE, WRONG_CREDENTIALS, type Requester } from "../../../desktop/shared/login";
import { ChildProcess } from "../../../desktop/shared/server";
import { AUTH_FILE, AccountGate, isAccountMessage, watchFolder, type AccountHost, type Watch } from "./account";
import { APP_SERVER_ARGS, AppServer, childEnvironment } from "./node";
import { EditorPrompts, FAILED, PolicyFilter, isRefusal } from "./policy";

const VECTORS = path.resolve(__dirname, "../../../ragon-rs/web/vectors/account.json");
const SENTINEL = "s3ntinel-PASSWORD-7f1c";

type Call = { method: string; params: unknown };
type RunCall = { ragon: string; args: string[]; env: NodeJS.ProcessEnv };

/** `ragon login status --json` of a node with accounts, signed out. */
const SIGNED_OUT = {
  lang: "en",
  text: { SignInTitle: "Sign in to {0}" },
  reachable: true,
  accounts: true,
  setup: false,
  local: true,
  node: "box",
  primary: "box",
  company: false,
  signedIn: false,
  user: null,
  role: null,
  apiKey: false,
  error: null,
  replaced: null,
};

/** A gate on stand-ins: `answer` is what the child answers a request with (a throw rejects it). */
function gate(options: { answer?: (call: Call) => unknown; status?: unknown; ragon?: string | null; runFails?: string; env?: NodeJS.ProcessEnv } = {}) {
  const requests: Call[] = [];
  const runs: RunCall[] = [];
  const server: Requester = {
    async request(method, params) {
      const call = { method, params };
      requests.push(call);
      return options.answer ? options.answer(call) : { id: 1, result: {} };
    },
  };
  const host: AccountHost = {
    server,
    ragon: () => (options.ragon === undefined ? "/opt/ragon/bin/ragon" : options.ragon),
    locale: () => "de",
    env: options.env ?? { PATH: "/usr/bin" },
    run: async (ragon, args, env) => {
      runs.push({ ragon, args, env });
      if (options.runFails) throw new Error(options.runFails);
      return `notice first\n${JSON.stringify(options.status ?? SIGNED_OUT)}\n`;
    },
    runWithInput: async (ragon, args, env) => {
      runs.push({ ragon, args, env });
      return '{"ok":true,"username":null,"role":null,"unlinked":[]}\n';
    },
  };
  return { gate: new AccountGate(host), requests, runs };
}

const signInMessage = (mode: string, password: string = SENTINEL) => ({ type: "account/signIn", mode, username: " ann ", password });
// Messages in policy.json's `desktopAccount` that belong only to Electron (host-inventory.json `"ide": "none"`).
const ELECTRON_ONLY = new Set(["account/adminState", "account/adminSignIn", "account/companyStart", "account/companyCancel"]);

describe("the panel's account messages (vectors/account.json)", () => {
  it("answers every accepted case and refuses every other before anything runs, naming no value it carried", async () => {
    const vectors = JSON.parse(fs.readFileSync(VECTORS, "utf8")) as { cases: { name: string; message: unknown; accept: boolean }[] };
    expect(vectors.cases.length).toBeGreaterThanOrEqual(20);
    for (const testCase of vectors.cases) {
      const { gate: account, requests, runs } = gate({ answer: () => ({ id: 1, result: { type: "ragon", username: "ada", role: "user" } }) });
      const answer = await account.handle(testCase.message);
      const message = testCase.message as Record<string, unknown>;
      if (!testCase.accept || ELECTRON_ONLY.has(String(message?.type))) {
        expect(isRefusal(answer), testCase.name).toBe(true);
        expect(requests, testCase.name).toEqual([]);
        expect(runs, testCase.name).toEqual([]);
        if (testCase.accept) {
          expect(answer, testCase.name).toEqual({ [FAILED]: `Das Ragon-Panel kann ${String(message.type)} nicht senden.` });
        }
        const carried = message && typeof message === "object" && !Array.isArray(message) ? message : {};
        for (const key of ["username", "password", "confirm", "newPassword"]) {
          const value = carried[key];
          if (typeof value === "string" && value.length > 0) expect(JSON.stringify(answer).includes(value), `${testCase.name}: the refusal names ${key}`).toBe(false);
        }
        continue;
      }
      expect(isRefusal(answer), testCase.name).toBe(false);
      switch (message.type) {
        case "account/state":
          expect(requests, testCase.name).toEqual([]);
          expect(runs.map((run) => run.args), testCase.name).toEqual([["login", "status", "--json"]]);
          break;
        case "account/signIn":
          // The fields go through verbatim: an empty password, a long name, nothing trimmed.
          expect(requests, testCase.name).toEqual([{ method: "account/ragon/signIn", params: { mode: message.mode, username: message.username, password: message.password } }]);
          expect(runs, testCase.name).toEqual([]);
          break;
        case "account/replacePassword":
          expect(requests, testCase.name).toEqual([{ method: "account/ragon/signIn", params: { mode: "signIn", username: message.username, password: message.password, newPassword: message.newPassword } }]);
          expect(runs, testCase.name).toEqual([]);
          break;
        case "account/signOut":
          expect(requests, testCase.name).toEqual([{ method: "account/logout", params: undefined }]);
          break;
        case "account/lookPrimary":
          expect(requests, testCase.name).toEqual([]);
          expect(runs.map((run) => run.args), testCase.name).toEqual([["login", "--primary", message.choice, "--look", "--json"]]);
          break;
        case "account/usePrimary":
        case "account/signInAt":
        case "account/replacePasswordAt":
          expect(requests, testCase.name).toEqual([]);
          expect(runs.map((run) => run.args.slice(0, 5)), testCase.name).toEqual([["login", "--primary", message.choice, "--fingerprint", message.certificate]]);
          break;
        default:
          throw new Error(`${testCase.name}: a type the gate does not know`);
      }
    }
  });

  it("stops the child once another primary is taken, and not when the launcher refuses", async () => {
    const at = { choice: "studio", certificate: "0f".repeat(32), replace: "n1" };
    for (const [refused, stops] of [[false, 1], [true, 0]] as const) {
      const stopServer = vi.fn();
      const given: { args: string[]; input?: string }[] = [];
      const account = new AccountGate({
        server: { request: async () => ({}) }, ragon: () => "ragon", locale: () => "en", env: {}, stopServer,
        runWithInput: async (_ragon, args, _env, input) => {
          given.push({ args, input });
          return JSON.stringify(refused ? { ok: false, code: null, message: "another identity now" } : { ok: true, username: "ann", role: "user", unlinked: [] });
        },
      });
      expect(await account.handle({ type: "account/signInAt", ...at, mode: "signIn", username: "ann", password: SENTINEL }))
        .toEqual(refused ? { ok: false, code: null, message: "another identity now" } : { ok: true, username: "ann", role: "user", unlinked: [] });
      expect(stopServer).toHaveBeenCalledTimes(stops);
      expect(given[0].args.join(" ")).not.toContain(SENTINEL);
      expect(JSON.parse(given[0].input!)).toEqual({ mode: "signIn", username: "ann", password: SENTINEL });
    }
  });

  it("starts its child again when the sign-in was replaced in another window, the same name included", async () => {
    const stopServer = vi.fn();
    let status: object = { ...SIGNED_OUT, signedIn: true, user: "ann", fingerprint: "BA78-16BF-8F01-CFEA-4141" };
    const asked: string[] = [];
    const account = new AccountGate({
      server: { request: async (method) => { asked.push(method); return {}; } }, ragon: () => "ragon", locale: () => "en", env: {}, stopServer,
      run: async () => JSON.stringify(status),
    });
    await account.handle({ type: "account/state" });
    await account.handle({ type: "account/state" });
    expect(stopServer).not.toHaveBeenCalled();
    status = { ...status, fingerprint: "0F0F-0F0F-0F0F-0F0F-0F0F" };
    await account.handle({ type: "account/state" });
    expect(stopServer).toHaveBeenCalledTimes(1);
    expect(asked).toEqual([]);
  });

  it("tells the account messages from the protocol's", () => {
    for (const type of ["account/state", "account/signIn", "account/signOut", ...ELECTRON_ONLY]) {
      expect(isAccountMessage({ type })).toBe(true);
    }
    expect(isAccountMessage({ type: "account/login/start" })).toBe(false);
    expect(isAccountMessage({ type: "account/password" })).toBe(false);
    expect(isAccountMessage({ id: 1, method: "account/read", params: {} })).toBe(false);
    expect(isAccountMessage(["account/state"])).toBe(false);
    expect(isAccountMessage(null)).toBe(false);
  });
});

describe("a one-time password in the panel (#6071)", () => {
  it("a one-time password leads to the new-password step (bug #6071)", async () => {
    const one = gate({ answer: () => ({ id: 1, result: { type: "ragon", username: "ann", role: "user", mustChangePassword: false } }) });
    expect(await one.gate.handle({ type: "account/replacePassword", username: "ann", password: SENTINEL, newPassword: "fixture-next" }))
      .toMatchObject({ ok: true, username: "ann" });
    expect(one.requests).toEqual([{ method: "account/ragon/signIn", params: { mode: "signIn", username: "ann", password: SENTINEL, newPassword: "fixture-next" } }]);
    expect(await one.gate.handle({ type: "account/replacePasswordAt", choice: "alpha", certificate: "a1".repeat(32), replace: "no", username: "ann", password: SENTINEL, newPassword: "fixture-next" }))
      .toMatchObject({ ok: true });
    expect(one.runs.at(-1)?.args.join(" ")).not.toContain(SENTINEL);
  });
});

describe("the vendor's sign-in stays out of the panel", () => {
  const editor = new EditorPrompts({ prompt: null, airgapped: false, askRoot: "/nowhere/ask" });

  it("refuses account/login/start and a protocol frame that signs in, so a password reaches the child only through the gate", () => {
    const filter = new PolicyFilter();
    expect(filter.fromPanel({ id: 1, method: "account/login/start", params: { type: "chatgpt" } }, editor)).toHaveProperty("refuse");
    const signInFrame = filter.fromPanel({ id: 2, method: "account/ragon/signIn", params: { mode: "signIn", username: "ann", password: SENTINEL } }, editor);
    expect(signInFrame).toHaveProperty("refuse");
    expect(JSON.stringify(signInFrame).includes(SENTINEL)).toBe(false);
  });

  it("refuses account/login/start sent as an account message too, and runs nothing", async () => {
    const { gate: account, requests, runs } = gate();
    expect(isRefusal(await account.handle({ type: "account/login/start" }))).toBe(true);
    expect(requests).toEqual([]);
    expect(runs).toEqual([]);
  });
});

describe("the state the gate is drawn from", () => {
  it("is a separate `ragon login status --json` run in the editor's language, and decides whether the gate shows", async () => {
    const { gate: account, runs } = gate();
    const state = await account.handle({ type: "account/state" });
    expect(runs).toEqual([{ ragon: "/opt/ragon/bin/ragon", args: ["login", "status", "--json"], env: { PATH: "/usr/bin", LANG: "de.UTF-8" } }]);
    expect(state).toMatchObject({ accounts: true, signedIn: false, primary: "box", text: { SignInTitle: "Sign in to {0}" } });
    expect(isGate(accountView(state as never))).toBe(true);

    const signedIn = await gate({ status: { ...SIGNED_OUT, signedIn: true, user: "ann", role: "admin" } }).gate.handle({ type: "account/state" });
    expect(accountView(signedIn as never)).toEqual({ kind: "signedIn", user: "ann", role: "admin" });
    expect(isGate(accountView(signedIn as never))).toBe(false);

    const noAccounts = await gate({ status: { ...SIGNED_OUT, accounts: false } }).gate.handle({ type: "account/state" });
    expect(isGate(accountView(noAccounts as never))).toBe(false);
  });

  it("keeps the user's own language when the environment names one", async () => {
    const { gate: account, runs } = gate({ env: { LANG: "fr_FR.UTF-8" } });
    await account.handle({ type: "account/state" });
    expect(runs[0].env).toEqual({ LANG: "fr_FR.UTF-8" });
  });

  it("says Ragon is not installed when no ragon was found, and passes on what a failed run said", async () => {
    const missing = gate({ ragon: null });
    expect(await missing.gate.handle({ type: "account/state" })).toEqual({ [FAILED]: "Ragon ist auf diesem Gerät nicht installiert" });
    expect(missing.runs).toEqual([]);
    expect(await gate({ runFails: "error: the node's certificate changed" }).gate.handle({ type: "account/state" })).toEqual({ [FAILED]: "error: the node's certificate changed" });
  });
});

describe("signing in through the child", () => {
  it("sends the fields verbatim in the child's account/ragon/signIn and returns who is signed in", async () => {
    const { gate: account, requests } = gate({ answer: () => ({ id: 1, result: { type: "ragon", username: "ann", role: "admin", mustChangePassword: true } }) });
    expect(await account.handle(signInMessage("create"))).toEqual({ ok: true, username: "ann", role: "admin", mustChangePassword: true });
    expect(requests).toEqual([{ method: "account/ragon/signIn", params: { mode: "create", username: " ann ", password: SENTINEL } }]);
  });

  it("passes the server's three error codes on with its words", async () => {
    for (const [code, words] of [
      [WRONG_CREDENTIALS, "wrong username or password"],
      [NAME_TAKEN, "that username is taken"],
      [UNREACHABLE, "the accounts server cannot be reached"],
    ] as const) {
      const { gate: account } = gate({ answer: () => ({ id: 1, error: { code, message: words } }) });
      expect(await account.handle(signInMessage("signIn"))).toEqual({ ok: false, code, message: words });
    }
  });

  it("answers, never throws, when no child runs or the child does not answer", async () => {
    const { gate: account } = gate({
      answer: () => {
        throw new Error("the agent's server is not running");
      },
    });
    expect(await account.handle(signInMessage("signIn"))).toEqual({ ok: false, code: null, message: "the agent's server is not running" });
    expect(await gate({ answer: () => ({ id: 1, result: { type: "apiKey" } }) }).gate.handle(signInMessage("signIn"))).toEqual({
      ok: false,
      code: null,
      message: "The server's answer was not understood.",
    });
  });

  it("puts the password in nothing but the sign-in request's body", async () => {
    const answers = [
      () => ({ id: 1, result: { type: "ragon", username: "ann", role: "user" } }),
      () => ({ id: 1, error: { code: WRONG_CREDENTIALS, message: "wrong username or password" } }),
      () => {
        throw new Error("account/ragon/signIn did not answer");
      },
    ];
    const methods = new Set<string>();
    for (const answer of answers) {
      const { gate: account, requests, runs } = gate({ answer });
      const seen = [await account.handle(signInMessage("signIn")), await account.handle({ type: "account/state" }), await account.handle({ type: "account/signOut" })];
      for (const each of seen) expect(JSON.stringify(each).includes(SENTINEL)).toBe(false);
      expect(JSON.stringify(runs).includes(SENTINEL)).toBe(false);
      const carrying = requests.filter((call) => JSON.stringify(call).includes(SENTINEL));
      expect(carrying.map((call) => call.method)).toEqual(["account/ragon/signIn"]);
      for (const call of requests) methods.add(call.method);
    }
    // The only requests the gate makes of the child.
    expect([...methods].sort()).toEqual(["account/logout", "account/ragon/signIn"]);
  });
});

describe("signing out", () => {
  it("asks this window's child for account/logout, so it drops its cached auth", async () => {
    const { gate: account, requests, runs } = gate();
    expect(await account.handle({ type: "account/signOut" })).toEqual({ ok: true, message: null });
    expect(requests).toEqual([{ method: "account/logout", params: undefined }]);
    expect(runs).toEqual([]);
  });

  it("runs `ragon logout` when no child runs, and says so when there is no ragon either", async () => {
    const noChild = () => {
      throw new Error("the agent's server is not running");
    };
    const fallback = gate({ answer: noChild });
    expect(await fallback.gate.handle({ type: "account/signOut" })).toEqual({ ok: true, message: null });
    expect(fallback.runs.map((run) => run.args)).toEqual([["logout"]]);
    expect(await gate({ answer: noChild, ragon: null }).gate.handle({ type: "account/signOut" })).toEqual({ ok: false, message: "the agent's server is not running" });
  });

  it("passes the server's refusal on", async () => {
    const { gate: account } = gate({ answer: () => ({ id: 1, error: { message: "not signed in" } }) });
    expect(await account.handle({ type: "account/signOut" })).toEqual({ ok: false, message: "not signed in" });
  });
});

const SIGNED_IN_ADA = { ...SIGNED_OUT, signedIn: true, user: "ada", role: "user" };
const LOGOUT: Call = { method: "account/logout", params: undefined };

/** A home folder that is not there: nobody is signed in on this computer. */
const NO_HOME = path.join(os.tmpdir(), "ragon-no-such-home", String(process.pid));

/**
 * One editor window: its gate, the requests its child got, how often its panel was told to read its
 * state again, and every `ragon` run. `status` is what `ragon login status --json` prints now;
 * `child` answers a request (a throw: no child runs).
 */
function editorWindow(status: () => unknown, child: (call: Call) => unknown | Promise<unknown> = () => ({ id: 1, result: {} }), home?: string) {
  const requests: Call[] = [];
  const runs: string[][] = [];
  let refreshes = 0;
  const restarts: string[] = [];
  const host: AccountHost = {
    server: {
      async request(method, params) {
        const call = { method, params };
        requests.push(call);
        return await child(call);
      },
    },
    ragon: () => "/opt/ragon/bin/ragon",
    locale: () => "en",
    env: { PATH: "/usr/bin", CODEX_HOME: home ?? NO_HOME },
    run: async (_ragon, args) => {
      runs.push(args);
      return `${JSON.stringify(status())}\n`;
    },
    refresh: () => {
      refreshes += 1;
    },
    stopServer: () => void restarts.push("stop"),
    restart: () => void restarts.push("restart"),
  };
  return { gate: new AccountGate(host), requests, runs, restarts, refreshes: () => refreshes };
}

/** auth.json as Codex keeps it: the one sign-in, and no file after a sign-out. */
function writeAuth(home: string, user: string | null): void {
  const file = path.join(home, AUTH_FILE);
  if (user) fs.writeFileSync(file, JSON.stringify({ tokens: { access_token: `token-of-${user}` }, user }));
  else fs.rmSync(file, { force: true });
}

/** `ragon login status --json` as the launcher derives it from that file. */
function statusFrom(home: string): unknown {
  let user: string;
  try {
    user = (JSON.parse(fs.readFileSync(path.join(home, AUTH_FILE), "utf8")) as { user: string }).user;
  } catch {
    return SIGNED_OUT;
  }
  return { ...SIGNED_IN_ADA, user };
}

/** A watch that the test fires by hand. */
function handWatch() {
  const listeners: ((name: string | null) => void)[] = [];
  let closed = 0;
  const watch: Watch = (_folder, listener) => {
    listeners.push(listener);
    return {
      close() {
        closed += 1;
      },
    };
  };
  return { watch, fire: (name: string | null) => listeners.forEach((listener) => listener(name)), closed: () => closed };
}

describe("a sign-out in another window (one child per window, §3.1)", () => {
  it("two gates on one auth.json: window A signs out, window B's child gets account/logout and B's panel reads its state again", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-auth-"));
    writeAuth(home, "ada");
    let loggedOutB: () => void = () => {};
    const bLoggedOut = new Promise<void>((resolve) => {
      loggedOutB = resolve;
    });
    // A's child does what the app-server's logout does to the file: it removes the active entry.
    const a = editorWindow(
      () => statusFrom(home),
      (call) => {
        if (call.method === "account/logout") writeAuth(home, null);
        return { id: 1, result: {} };
      },
      home,
    );
    const b = editorWindow(
      () => statusFrom(home),
      (call) => {
        if (call.method === "account/logout") loggedOutB();
        return { id: 1, result: {} };
      },
      home,
    );
    expect(await a.gate.handle({ type: "account/state" })).toMatchObject({ signedIn: true, user: "ada" });
    expect(await b.gate.handle({ type: "account/state" })).toMatchObject({ signedIn: true, user: "ada" });
    // The default folder is $CODEX_HOME from the host's environment, watched for real.
    // macOS delivers events only some time after `fs.watch` has returned (FSEvents starts on its own),
    // so a write made at once can go unseen (ragon-tracker#2674): each watch is first seen to report one.
    const live = [false, false];
    const seen = (window: number): Watch => (folder, listener) =>
      watchFolder(folder, (name) => {
        live[window] = true;
        listener(name);
      });
    const watches = [a.gate.watchAuth(undefined, seen(0), 20), b.gate.watchAuth(undefined, seen(1), 20)];
    try {
      for (let i = 0; i < 200 && !(live[0] && live[1]); i++) {
        writeAuth(home, "ada"); // the same content: no window has anything to do
        await new Promise((resolve) => setTimeout(resolve, 20));
      }
      expect(live).toEqual([true, true]);
      expect(await a.gate.handle({ type: "account/signOut" })).toEqual({ ok: true, message: null });
      let timer: ReturnType<typeof setTimeout> | undefined;
      await Promise.race([bLoggedOut, new Promise((_, reject) => (timer = setTimeout(() => reject(new Error("window B's child was never told")), 5000)))]);
      clearTimeout(timer);
      // Any check still running ends, and one more finds nothing new: neither window logs out again.
      await Promise.all([a.gate.authChanged(), b.gate.authChanged()]);
      expect(a.requests).toEqual([LOGOUT]);
      expect(b.requests).toEqual([LOGOUT]);
      expect(b.refreshes()).toBe(1);
      expect(a.refreshes()).toBe(0);
      expect(await b.gate.handle({ type: "account/state" })).toMatchObject({ signedIn: false });
      // Neither window ran `ragon logout`: only the state was read.
      expect([...a.runs, ...b.runs].every((args) => args.join(" ") === "login status --json")).toBe(true);
    } finally {
      for (const watch of watches) watch.close();
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("leaves the child alone when the file changes but the session stays: a token refresh", async () => {
    let status: unknown = SIGNED_IN_ADA;
    const window = editorWindow(() => status);
    await window.gate.handle({ type: "account/state" });
    await window.gate.authChanged();
    expect(window.requests).toEqual([]);
    expect(window.refreshes()).toBe(0);
    expect(window.restarts).toEqual([]);
  });

  it("starts another child when another person signed in elsewhere, and logs nobody out", async () => {
    let status: unknown = SIGNED_IN_ADA;
    const window = editorWindow(() => status);
    await window.gate.handle({ type: "account/state" });
    status = { ...SIGNED_IN_ADA, user: "bob" };
    await window.gate.authChanged();
    expect(window.requests).toEqual([]);
    expect(window.restarts).toEqual(["stop", "restart"]);
  });

  it("does nothing on a state it could not read, and still acts on the next one", async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-auth-"));
    try {
      writeAuth(home, "ada");
      let status: unknown = SIGNED_IN_ADA;
      const window = editorWindow(() => status, undefined, home);
      await window.gate.handle({ type: "account/state" });
      status = { ...SIGNED_OUT, reachable: false, error: "the node did not answer" };
      await window.gate.authChanged();
      expect(window.requests).toEqual([]);
      expect(window.refreshes()).toBe(0);
      // The same answer once the sign-in is gone: the window still follows.
      writeAuth(home, null);
      await window.gate.authChanged();
      expect(window.requests).toEqual([LOGOUT]);
      expect(window.refreshes()).toBe(1);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("logs the child out once, however often the file changes afterwards", async () => {
    let status: unknown = SIGNED_IN_ADA;
    const window = editorWindow(() => status);
    await window.gate.handle({ type: "account/state" });
    status = SIGNED_OUT;
    await Promise.all([window.gate.authChanged(), window.gate.authChanged(), window.gate.authChanged()]);
    await window.gate.authChanged();
    expect(window.requests).toEqual([LOGOUT]);
    expect(window.refreshes()).toBe(1);
  });

  it("with no child running, redraws the panel and runs no `ragon logout`", async () => {
    let status: unknown = SIGNED_IN_ADA;
    const window = editorWindow(
      () => status,
      () => {
        throw new Error("the agent's server is not running");
      },
    );
    await window.gate.handle({ type: "account/state" });
    status = SIGNED_OUT;
    await window.gate.authChanged();
    expect(window.requests).toEqual([LOGOUT]);
    expect(window.refreshes()).toBe(1);
    expect(window.runs.map((args) => args[0])).toEqual(["login", "login"]);
  });

  it("this window's own sign-out reaches its child once, even when its change is read while the sign-out runs", async () => {
    let status: unknown = SIGNED_IN_ADA;
    let gateRef: AccountGate | null = null;
    const window = editorWindow(
      () => status,
      async (call) => {
        if (call.method === "account/logout") {
          status = SIGNED_OUT;
          await gateRef?.authChanged();
        }
        return { id: 1, result: {} };
      },
    );
    gateRef = window.gate;
    await window.gate.handle({ type: "account/state" });
    expect(await window.gate.handle({ type: "account/signOut" })).toEqual({ ok: true, message: null });
    await window.gate.authChanged();
    expect(window.requests).toEqual([LOGOUT]);
    expect(window.refreshes()).toBe(0);
  });

  it("follows a sign-out made before the panel read any state", async () => {
    const window = editorWindow(() => SIGNED_OUT);
    await window.gate.authChanged();
    expect(window.requests).toEqual([LOGOUT]);
    await window.gate.authChanged();
    expect(window.requests).toEqual([LOGOUT]);
  });

  it("a panel that reads its state before the watch does still gets its child logged out, once", async () => {
    let status: unknown = SIGNED_IN_ADA;
    const window = editorWindow(() => status);
    await window.gate.handle({ type: "account/state" });
    status = SIGNED_OUT;
    expect(await window.gate.handle({ type: "account/state" })).toMatchObject({ signedIn: false });
    expect(window.requests).toEqual([LOGOUT]);
    await window.gate.authChanged();
    expect(window.requests).toEqual([LOGOUT]);
  });

  it("a panel opening signed out does not log its child out", async () => {
    const window = editorWindow(() => SIGNED_OUT);
    expect(await window.gate.handle({ type: "account/state" })).toMatchObject({ signedIn: false });
    expect(window.requests).toEqual([]);
  });

  it("keeps watching after a part of the host threw", async () => {
    let status: unknown = SIGNED_IN_ADA;
    const requests: Call[] = [];
    let ragonThrows = true;
    const account = new AccountGate({
      server: {
        async request(method, params) {
          requests.push({ method, params });
          return { id: 1, result: {} };
        },
      },
      ragon: () => {
        if (ragonThrows) throw new Error("the window is closing");
        return "/opt/ragon/bin/ragon";
      },
      locale: () => "en",
      env: { PATH: "/usr/bin" },
      run: async () => JSON.stringify(status),
      refresh: () => {
        throw new Error("the panel is gone");
      },
    });
    await expect(account.authChanged()).resolves.toBeUndefined();
    ragonThrows = false;
    await account.handle({ type: "account/state" });
    status = SIGNED_OUT;
    await expect(account.authChanged()).resolves.toBeUndefined();
    expect(requests).toEqual([LOGOUT]);
    status = SIGNED_IN_ADA;
    await account.authChanged();
    status = SIGNED_OUT;
    await account.authChanged();
    expect(requests).toEqual([LOGOUT, LOGOUT]);
  });
});

describe("watching the sign-in's files", () => {
  it("reads only their changes, several at once as one, and stops on close", async () => {
    vi.useFakeTimers();
    try {
      const hand = handWatch();
      const window = editorWindow(() => SIGNED_IN_ADA);
      const watch = window.gate.watchAuth(path.join(os.tmpdir(), "ragon-hand-watched"), hand.watch, 50);
      hand.fire("auth.json.lock");
      hand.fire("model_catalog.json");
      await vi.advanceTimersByTimeAsync(100);
      expect(window.runs).toEqual([]);
      hand.fire("auth.json");
      hand.fire(".auth.json.tmp");
      hand.fire(null);
      hand.fire("auth.json");
      await vi.advanceTimersByTimeAsync(100);
      expect(window.runs).toEqual([["login", "status", "--json"]]);
      hand.fire("primary.json");
      await vi.advanceTimersByTimeAsync(100);
      expect(window.runs.length).toBe(2);
      hand.fire("auth.json");
      watch.close();
      await vi.advanceTimersByTimeAsync(100);
      expect(window.runs.length).toBe(2);
      expect(hand.closed()).toBe(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("gives a handle that does nothing when there is no folder to watch", () => {
    const window = editorWindow(() => SIGNED_IN_ADA);
    const missing = window.gate.watchAuth(path.join(os.tmpdir(), "ragon-no-such-folder", String(process.pid)));
    missing.close();
    const none = window.gate.watchAuth(null);
    none.close();
    expect(window.runs).toEqual([]);
  });
});

const REAL_RAGON = (process.env.RAGON_REAL_BIN ?? process.env.RAGON_BIN ?? "").trim();
const REAL_GATE = process.env.RAGON_RELEASE_GATE === "1";
const realAccountDescribe = REAL_RAGON !== "" || REAL_GATE ? describe : describe.skip;

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.once("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      const port = typeof addr === "object" && addr ? addr.port : 0;
      srv.close((err) => (err ? reject(err) : resolve(port)));
    });
  });
}

function makeFakeJwt(username: string, role: string): string {
  const header = Buffer.from(JSON.stringify({ alg: "none", typ: "JWT" })).toString("base64url");
  // The account service signs the role as the plan type (accounts_jwt.py); it sends no top-level role.
  // Its primary is named too: a sign-in for another one is not stored.
  const claims = {
    sub: username, preferred_username: username, "https://ragon.dev/auth": { org: "box" },
    "https://api.openai.com/auth": { chatgpt_plan_type: role, chatgpt_account_id: username },
  };
  const payload = Buffer.from(JSON.stringify(claims)).toString("base64url");
  return `${header}.${payload}.sig`;
}

/** A primary with accounts, over TLS as every sign-in is; its model routes are the stub's. */
function startNodeGateFixture(stubPort: number, dir: string): Promise<Primary> {
  const users = new Map<string, { password: string; role: string }>();
  const answer = (req: http.IncomingMessage, res: http.ServerResponse): boolean => {
    const urlPath = (req.url ?? "/").split("?")[0];
    if (urlPath.startsWith("/v1/")) {
      const proxy = http.request(
        {
          host: "127.0.0.1",
          port: stubPort,
          method: req.method,
          path: req.url,
          headers: req.headers,
        },
        (upstream) => {
          res.writeHead(upstream.statusCode ?? 502, upstream.headers);
          upstream.pipe(res);
        },
      );
      proxy.on("error", () => res.writeHead(502).end());
      req.pipe(proxy);
      return true;
    }

    const sendJson = (status: number, body: unknown) => {
      const raw = Buffer.from(JSON.stringify(body));
      res.writeHead(status, { "Content-Type": "application/json", "Content-Length": raw.length });
      res.end(raw);
    };

    if (req.method === "GET" && urlPath === "/ragon/v1/setup") {
      sendJson(200, {
        setup: users.size === 0,
        local: true,
        company: false,
        password_login: true,
      });
      return true;
    }
    if (req.method === "POST" && (urlPath === "/ragon/v1/users" || urlPath === "/oauth/token")) {
      const chunks: Buffer[] = [];
      req.on("data", (c: Buffer) => chunks.push(c));
      req.on("end", () => {
        let body: Record<string, unknown> = {};
        try {
          body = JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<string, unknown>;
        } catch {
          sendJson(400, { error: "invalid_request" });
          return;
        }
        const username = typeof body.username === "string" ? body.username.trim() : "";
        const password = typeof body.password === "string" ? body.password : "";
        if (urlPath === "/ragon/v1/users") {
          if (!/^[A-Za-z0-9._-]{1,32}$/.test(username) || !password) {
            sendJson(400, { error: "invalid_username" });
            return;
          }
          if (users.has(username)) {
            sendJson(409, { error: "username_taken" });
            return;
          }
          const role = users.size === 0 ? "admin" : "user";
          users.set(username, { password, role });
          sendJson(200, {
            id_token: makeFakeJwt(username, role),
            access_token: `acc-${randomUUID()}`,
            refresh_token: `ref-${randomUUID()}`,
          });
          return;
        }
        const existing = users.get(username);
        if (!existing || existing.password !== password) {
          sendJson(401, { error: "invalid_grant" });
          return;
        }
        sendJson(200, {
          id_token: makeFakeJwt(username, existing.role),
          access_token: `acc-${randomUUID()}`,
          refresh_token: `ref-${randomUUID()}`,
        });
      });
      return true;
    }
    return false;
  };
  return startPrimary(dir, "box", { accounts: true, answer });
}

realAccountDescribe("AccountGate against the built ragon app-server and login status CLI (tracker #152 / b-ide-02)", () => {
  const repoRoot = path.resolve(__dirname, "../../..");
  const stubScript = path.join(repoRoot, ".github", "scripts", "stub_model_server.py");
  const pythonBin = process.env.PYTHON && fs.existsSync(process.env.PYTHON)
    ? process.env.PYTHON
    : process.platform === "win32"
      ? "python"
      : "python3";

  it(
    "creates an account, signs in, propagates sign-out across two real ragon app-server windows, and fails when app-server disconnects",
    async () => {
      expect(REAL_RAGON, "RAGON_REAL_BIN or RAGON_BIN must name the built ragon binary").not.toBe("");
      expect(fs.existsSync(REAL_RAGON), `missing built ragon at ${REAL_RAGON}`).toBe(true);
      expect(fs.existsSync(stubScript), `missing stub_model_server.py at ${stubScript}`).toBe(true);

      const stubPort = await freePort();
      const stub = spawn(pythonBin, [stubScript, String(stubPort)], {
        cwd: repoRoot,
        stdio: ["ignore", "ignore", "pipe"],
      });
      const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-real-acct-")));
      const gateFixture = await startNodeGateFixture(stubPort, path.join(root, "primary"));
      const userHome = path.join(root, "user-home");
      const codexHome = path.join(root, "codex-home");
      const workspace = path.join(root, "workspace");
      const runtimeDir = path.join(root, "runtime");
      fs.mkdirSync(path.join(userHome, ".config"), { recursive: true });
      fs.mkdirSync(path.join(userHome, ".local", "share"), { recursive: true });
      fs.mkdirSync(codexHome, { recursive: true });
      fs.mkdirSync(workspace, { recursive: true });
      fs.mkdirSync(runtimeDir, { recursive: true, mode: 0o700 });

      const env: NodeJS.ProcessEnv = {
        ...process.env,
        HOME: userHome,
        USERPROFILE: userHome,
        CODEX_HOME: codexHome,
        XDG_CONFIG_HOME: path.join(userHome, ".config"),
        XDG_DATA_HOME: path.join(userHome, ".local", "share"),
        XDG_RUNTIME_DIR: runtimeDir,
        DREAMFERENCE_VLLM_HOST: gateFixture.url,
      };
      delete env.RAGON_API_KEY;
      delete env.OPENAI_API_KEY;
      delete env.DREAMFERENCE_RAGON_AIRGAPPED;
      delete env.DREAMFERENCE_CONFIG_PATH;

      function makeRealWindow() {
        let childProc: ChildProcess | null = null;
        let refreshes = 0;
        const exits: (number | null)[] = [];
        const stderr: string[] = [];
        const server = new AppServer(
          {
            message: () => undefined,
            protocolError: () => undefined,
            stderr: (line) => stderr.push(line),
            exit: (code) => exits.push(code),
          },
          {
            env,
            cwd: workspace,
            restart: null,
            spawn: (found, events, opts) => {
              const proc = new ChildProcess(
                { file: found.path, args: APP_SERVER_ARGS, env: childEnvironment(opts.env), cwd: opts.cwd },
                events,
              );
              childProc = proc;
              return proc;
            },
          },
        );
        const accountGate = new AccountGate({
          server,
          ragon: () => REAL_RAGON,
          locale: () => "en",
          env,
          refresh: () => {
            refreshes += 1;
          },
        });
        return {
          server,
          gate: accountGate,
          /** Starts the child and does the panel's handshake: the server refuses every request before it. */
          connect: async () => {
            server.start({ path: REAL_RAGON, via: "setting" });
            const answer = await server
              .request("initialize", {
                clientInfo: { name: "ragon_vscode", title: "Ragon for VS Code", version: "0.9.10" },
                capabilities: { experimentalApi: true, requestAttestation: false },
              })
              .catch((error: Error) => {
                throw new Error(`${error.message} (exits ${JSON.stringify(exits)})\n${stderr.join("\n")}`);
              });
            expect(answer).toHaveProperty("result");
            await server.send({ method: "initialized" });
          },
          pid: () => childProc?.pid,
          exits,
          refreshes: () => refreshes,
        };
      }

      const winA = makeRealWindow();
      const winB = makeRealWindow();
      let watchA: { close(): void } | null = null;
      let watchB: { close(): void } | null = null;

      try {
        // Wait for stub_model_server behind the gate.
        const stop = Date.now() + 15_000;
        for (;;) {
          const ok = await new Promise<boolean>((resolve) => {
            http
              .get(`http://127.0.0.1:${stubPort}/v1/models`, (res) => {
                res.resume();
                resolve(res.statusCode === 200);
              })
              .on("error", () => resolve(false));
          });
          if (ok) break;
          if (Date.now() > stop) throw new Error("the stub's /v1/models never answered 200");
          await new Promise((r) => setTimeout(r, 40));
        }

        // Nobody confirmed this primary yet: the panel asks, and the yes is about what it showed.
        const asked = accountView((await winA.gate.handle({ type: "account/state" })) as never);
        expect(asked).toMatchObject({ kind: "firstTrust", name: "box", id: "box" });
        const { certificate } = asked as { certificate: string };
        expect(await winA.gate.handle({ type: "account/usePrimary", choice: "box", certificate, replace: "no" })).toMatchObject({ ok: true });

        const initialState = await winA.gate.handle({ type: "account/state" });
        expect(initialState).toMatchObject({
          reachable: true,
          accounts: true,
          signedIn: false,
          passwordLogin: true,
          primary: "box",
        });
        expect(isGate(accountView(initialState as never))).toBe(true);

        // One window after the other: two servers creating the state databases of a fresh CODEX_HOME at
        // the same moment can end one of them (tracker #1032).
        await winA.connect();
        await winB.connect();

        const syntheticPassword = `pw-${randomUUID()}`;
        const created = await winA.gate.handle({
          type: "account/signIn",
          mode: "create",
          username: "ada",
          password: syntheticPassword,
        });
        expect(created).toEqual({
          ok: true,
          username: "ada",
          role: "admin",
          mustChangePassword: false,
          issuer: gateFixture.url,
          nodeId: "box",
        });
        expect(fs.existsSync(path.join(codexHome, AUTH_FILE))).toBe(true);

        const duplicate = await winA.gate.handle({
          type: "account/signIn",
          mode: "create",
          username: "ada",
          password: syntheticPassword,
        });
        expect(duplicate).toMatchObject({ ok: false, code: NAME_TAKEN });

        const wrongPw = await winA.gate.handle({
          type: "account/signIn",
          mode: "signIn",
          username: "ada",
          password: "wrong-password",
        });
        expect(wrongPw).toMatchObject({ ok: false, code: WRONG_CREDENTIALS });

        const stateA = await winA.gate.handle({ type: "account/state" });
        const stateB = await winB.gate.handle({ type: "account/state" });
        expect(stateA).toMatchObject({ signedIn: true, user: "ada", role: "admin" });
        expect(stateB).toMatchObject({ signedIn: true, user: "ada", role: "admin" });
        expect(isGate(accountView(stateA as never))).toBe(false);

        // Watch real CODEX_HOME/auth.json in both windows; sign out in A, verify B refreshes to signed out.
        watchA = winA.gate.watchAuth(codexHome, undefined, 30);
        watchB = winB.gate.watchAuth(codexHome, undefined, 30);

        const signedOut = await winA.gate.handle({ type: "account/signOut" });
        expect(signedOut).toEqual({ ok: true, message: null });

        for (let i = 0; i < 100 && winB.refreshes() === 0; i++) {
          await new Promise((r) => setTimeout(r, 40));
        }
        expect(winB.refreshes()).toBeGreaterThanOrEqual(1);
        expect(await winB.gate.handle({ type: "account/state" })).toMatchObject({ signedIn: false });

        // Disconnecting winA's real app-server causes signIn to fail instead of succeeding.
        const pidA = winA.pid();
        expect(typeof pidA === "number" && pidA > 0).toBe(true);
        process.kill(pidA!, "SIGKILL");
        for (let i = 0; i < 100 && winA.exits.length === 0; i++) {
          await new Promise((r) => setTimeout(r, 30));
        }
        const afterDisconnect = await winA.gate.handle({
          type: "account/signIn",
          mode: "signIn",
          username: "ada",
          password: syntheticPassword,
        });
        expect(afterDisconnect).toMatchObject({ ok: false });
      } finally {
        watchA?.close();
        watchB?.close();
        await Promise.all([winA.server.stop(), winB.server.stop()]);
        await gateFixture.close();
        stub.kill("SIGKILL");
        fs.rmSync(root, { recursive: true, force: true });
      }
    },
    60_000,
  );
});

// Tracker #1108: the panel's gate and its child against the real launcher, at a primary that is replaced.
realAccountDescribe("the panel at a primary whose certificate it remembers", () => {
  it.skipIf(process.platform === "win32")("asks about the first primary and once when another one holds the name, and starts after each yes", async () => {
    const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-replaced-")));
    const env: NodeJS.ProcessEnv = { ...process.env, HOME: home, USERPROFILE: home, CODEX_HOME: path.join(home, ".ragon"), XDG_CONFIG_HOME: path.join(home, ".config"), XDG_DATA_HOME: path.join(home, ".local/share"), LANG: "en_US.UTF-8", LANGUAGE: "en" };
    delete env.DREAMFERENCE_RAGON_NODE;
    fs.mkdirSync(env.CODEX_HOME!);
    const stopServer = vi.fn();
    const panel = new AccountGate({ server: { request: async () => ({}) }, ragon: () => REAL_RAGON, locale: () => "en", env, stopServer });
    const face = async (primary: Primary) => {
      env.DREAMFERENCE_VLLM_HOST = primary.url;
      const state = await panel.handle({ type: "account/state" });
      expect(isRefusal(state), JSON.stringify(state)).toBe(false);
      return accountView(state as Parameters<typeof accountView>[0]);
    };
    /** The panel's child: what it says on stderr when it ends, or "" once it answers `initialize`. */
    const child = () => new Promise<string>((resolve, reject) => {
      const started = spawn(REAL_RAGON, [...APP_SERVER_ARGS], { env: childEnvironment(env), stdio: "pipe" });
      let said = "";
      const timer = setTimeout(() => { started.kill("SIGKILL"); reject(new Error(`no answer: ${said.slice(-600)}`)); }, 60_000);
      started.stderr.on("data", (chunk) => { said += String(chunk); });
      started.stdout.once("data", () => { clearTimeout(timer); started.removeAllListeners("close"); started.kill("SIGKILL"); resolve(""); });
      started.once("close", () => { clearTimeout(timer); resolve(said || "ended without a word"); });
      started.stdin.write(`${JSON.stringify({ id: 1, method: "initialize", params: { clientInfo: { name: "t", version: "1" }, capabilities: null } })}\n`);
    });
    /** The yes to the question `view` shows. */
    const use = (view: ReturnType<typeof accountView>, id: string, kind: "firstTrust" | "replaced") => {
      expect(view).toMatchObject({ kind, name: id, id });
      return panel.handle({ type: "account/usePrimary", choice: id, certificate: (view as { certificate: string }).certificate, replace: "no" });
    };
    let primary = await startPrimary(path.join(home, "first"), "t-first");
    try {
      env.DREAMFERENCE_VLLM_HOST = primary.url;
      expect(await child()).toContain("Confirm t-first");
      expect(await use(await face(primary), "t-first", "firstTrust")).toMatchObject({ ok: true });
      expect(stopServer).toHaveBeenCalledTimes(1);
      expect((await face(primary)).kind).toBe("none");
      expect(await child()).toBe("");
      expect(await child()).toBe("");
      await primary.close();
      primary = await startPrimary(path.join(home, "second"), "t-second");
      const view = await face(primary);
      expect(await child()).toContain("localhost was replaced");
      expect(await use(view, "t-second", "replaced")).toMatchObject({ ok: true });
      expect(stopServer).toHaveBeenCalledTimes(2);
      expect((await face(primary)).kind).toBe("none");
      expect(await child()).toBe("");
    } finally {
      await primary.close();
      fs.rmSync(home, { recursive: true, force: true });
    }
  }, 300_000);
});
