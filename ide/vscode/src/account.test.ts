// The panel's account gate (account.ts; specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §6) against
// `ragon web`'s conformance cases for the account messages (ragon-rs/web/vectors/account.json), a
// stand-in child that records the host's own requests and a stand-in `ragon` that records its
// arguments. A sentinel password checks that it reaches nothing but the sign-in request's body.

import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { accountView, isGate } from "../../../desktop/ui/src/account";
import { NAME_TAKEN, UNREACHABLE, WRONG_CREDENTIALS, type Requester } from "../../../desktop/shared/login";
import { AccountGate, TEXT, isAccountMessage, type AccountHost } from "./account";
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
  signedIn: false,
  user: null,
  role: null,
  apiKey: false,
  error: null,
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
  };
  return { gate: new AccountGate(host), requests, runs };
}

const signInMessage = (mode: string, password: string = SENTINEL) => ({ type: "account/signIn", mode, username: " ann ", password });

describe("the panel's account messages (vectors/account.json)", () => {
  it("answers every accepted case and refuses every other before anything runs, naming no value it carried", async () => {
    const vectors = JSON.parse(fs.readFileSync(VECTORS, "utf8")) as { cases: { name: string; message: unknown; accept: boolean }[] };
    expect(vectors.cases.length).toBeGreaterThanOrEqual(20);
    for (const testCase of vectors.cases) {
      const { gate: account, requests, runs } = gate({ answer: () => ({ id: 1, result: { type: "ragon", username: "ada", role: "user" } }) });
      const answer = await account.handle(testCase.message);
      const message = testCase.message as Record<string, unknown>;
      if (!testCase.accept) {
        expect(isRefusal(answer), testCase.name).toBe(true);
        expect(requests, testCase.name).toEqual([]);
        expect(runs, testCase.name).toEqual([]);
        const carried = message && typeof message === "object" && !Array.isArray(message) ? message : {};
        for (const key of ["username", "password", "confirm"]) {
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
        case "account/signOut":
          expect(requests, testCase.name).toEqual([{ method: "account/logout", params: undefined }]);
          break;
        default:
          throw new Error(`${testCase.name}: a type the gate does not know`);
      }
    }
  });

  it("tells the account messages from the protocol's", () => {
    for (const type of ["account/state", "account/signIn", "account/signOut"]) expect(isAccountMessage({ type })).toBe(true);
    expect(isAccountMessage({ type: "account/login/start" })).toBe(false);
    expect(isAccountMessage({ type: "account/password" })).toBe(false);
    expect(isAccountMessage({ id: 1, method: "account/read", params: {} })).toBe(false);
    expect(isAccountMessage(["account/state"])).toBe(false);
    expect(isAccountMessage(null)).toBe(false);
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
    expect(await missing.gate.handle({ type: "account/state" })).toEqual({ [FAILED]: TEXT.notInstalled });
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
  it("asks the child's account/logout, so the running server reloads its auth", async () => {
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
