// The window's account messages through the real router (ipc-account.ts, what main.ts's `handle`
// sends every `account/` message to), with the real CompanyLogin, vetting and sign-out behind it
// (fake-tests audit rows 99, 103). Before, these were cases of a switch inside Electron's main
// function that no test could reach, and company-login.test.ts called CompanyLogin directly.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { LoginAccountResponse } from "../../ui/src/protocol/v2/LoginAccountResponse";
import { CompanyLogin } from "./company-login";
import type { ForView } from "./api";
import { accountMessage, companyEnded, followedAccount } from "./ipc-account";
import { nodeScript } from "./test-ragon";

const DEVICE = { type: "chatgptDeviceCode", loginId: "login-1", verificationUrl: "https://primary.example/device", userCode: "ABCD-1234" } satisfies LoginAccountResponse;

function setup(ragon: string | null = null, home: string | null = null) {
  const calls: { method: string; params: unknown }[] = [];
  const server = {
    request: async (method: string, params: unknown) => {
      calls.push({ method, params });
      return method === "account/login/start" ? { result: DEVICE } : { result: {} };
    },
  };
  const opened: string[] = [];
  const signIn = vi.fn(async () => ({ ok: true as const, username: "ada", role: "user", mustChangePassword: false }));
  const clear = vi.fn();
  const state = vi.fn(async () => ({ wants: "password" as const, binding: "asked-1", account: "ada", node: "box" }));
  const adminSignIn = vi.fn(async () => ({ ok: true as const }));
  const delivered: ForView[] = [];
  const ipc = followedAccount({
    server,
    ragon: () => ragon,
    locale: () => "en-US",
    session: { signIn, state, adminSignIn, clear },
    companyLogin: new CompanyLogin(async (url) => void opened.push(url)),
    stopServer: vi.fn(),
  }, () => home, (message) => void delivered.push(message));
  return { delivered, calls, opened, signIn, adminSignIn, clear, ipc };
}

// The build of the Mac app names its own launcher in RAGON_BIN; "no ragon here" is the test's to say.
beforeEach(() => void vi.stubEnv("RAGON_BIN", undefined));
afterEach(() => void vi.unstubAllEnvs());

describe("the account router", () => {
  it("starts a company sign-in: the server's device-code login, the page opened, the code handed back", async () => {
    const { calls, opened, ipc } = setup();
    await expect(accountMessage({ type: "account/companyStart" }, ipc)).resolves.toMatchObject({ ok: true, loginId: "login-1", userCode: "ABCD-1234" });
    expect(calls).toEqual([{ method: "account/login/start", params: { type: "chatgptDeviceCode" } }]);
    expect(opened).toEqual(["https://primary.example/device"]);
    expect(ipc.companyLogin.waiting).toBe(true);
    // Cancel ends the waiting login on the server.
    await expect(accountMessage({ type: "account/companyCancel" }, ipc)).resolves.toEqual({ ok: true });
    expect(calls.at(-1)).toEqual({ method: "account/login/cancel", params: { loginId: "login-1" } });
    expect(ipc.companyLogin.waiting).toBe(false);
  });

  it("keeps the server and Admin's session when a primary was not taken, and refuses half a message", async () => {
    const { clear, ipc } = setup();
    // No ragon here, so no primary can be taken; main-router.test.ts runs the yes.
    const to = { choice: "studio", certificate: "a".repeat(64), replace: "n1" };
    await expect(accountMessage({ type: "account/usePrimary", ...to }, ipc)).resolves.toMatchObject({ ok: false });
    await expect(accountMessage({ type: "account/signInAt", ...to, mode: "signIn", username: "ada", password: "x" }, ipc)).resolves.toMatchObject({ ok: false });
    await expect(accountMessage({ type: "account/lookPrimary", choice: "studio" }, ipc)).resolves.toMatchObject({ error: expect.stringContaining("not installed") });
    await expect(accountMessage({ type: "account/usePrimary", choice: "studio" }, ipc)).rejects.toThrow();
    expect(ipc.stopServer).not.toHaveBeenCalled();
    expect(clear).not.toHaveBeenCalled();
  });

  it("has no message that trusts a changed primary without a sign-in", async () => {
    await expect(accountMessage({ type: "account/trustPrimary", certificate: "a".repeat(64) }, setup().ipc)).rejects.toThrow("unknown account message");
  });

  it("signs out: forgets the admin session, ends a waiting company login, asks the server to log out", async () => {
    const { calls, clear, ipc } = setup();
    await accountMessage({ type: "account/companyStart" }, ipc);
    await expect(accountMessage({ type: "account/signOut" }, ipc)).resolves.toEqual({ ok: true, message: null });
    expect(clear).toHaveBeenCalledTimes(1);
    expect(calls.map((c) => c.method)).toEqual(["account/login/start", "account/login/cancel", "account/logout"]);
  });

  it("asks Admin's session about the password and hands it that password with what it was asked for", async () => {
    const { calls, adminSignIn, ipc } = setup();
    await expect(accountMessage({ type: "account/adminState" }, ipc)).resolves.toEqual({ wants: "password", binding: "asked-1", account: "ada", node: "box" });
    await expect(accountMessage({ type: "account/adminSignIn", password: "pw", binding: "asked-1" }, ipc)).resolves.toEqual({ ok: true });
    expect(adminSignIn).toHaveBeenCalledWith("pw", "asked-1");
    await expect(accountMessage({ type: "account/adminSignIn", password: "pw" }, ipc)).rejects.toThrow();
    await expect(accountMessage({ type: "account/adminSignIn", username: "ada", password: "pw", binding: "asked-1" }, ipc)).rejects.toThrow();
    expect(adminSignIn).toHaveBeenCalledTimes(1);
    expect(calls).toEqual([]);
  });

  it("passes a sign-in's fields on only after the shared policy has vetted them", async () => {
    const { signIn, ipc } = setup();
    await accountMessage({ type: "account/signIn", mode: "create", username: "ada", password: "" }, ipc);
    expect(signIn).toHaveBeenCalledWith(ipc.server, "create", "ada", "");
    signIn.mockClear();
    await expect(accountMessage({ type: "account/signIn", mode: "root", username: "ada", password: "x" }, ipc)).rejects.toThrow();
    await expect(accountMessage({ type: "account/signIn", mode: "signIn", username: "ada", password: "x", admin: true }, ipc)).rejects.toThrow();
    expect(signIn).not.toHaveBeenCalled();
  });

  it("routes a replacement only after vetting its fields", async () => {
    const { signIn, ipc } = setup();
    const message = { type: "account/replacePassword", username: "ada", password: "fixture-temporary" };
    await expect(accountMessage(message, ipc)).rejects.toThrow();
    expect(signIn).not.toHaveBeenCalled();

    await accountMessage({ ...message, newPassword: "fixture-new" }, ipc);
    expect(signIn).toHaveBeenCalledExactlyOnceWith(ipc.server, "signIn", "ada", "fixture-temporary", "fixture-new");
  });

  it.fails("ignores an inherited RAGON_BIN in the missing-launcher fixture (bug #4714)", async () => {
    vi.stubEnv("RAGON_BIN", process.execPath);
    try {
      const { ipc } = setup();
      await expect(accountMessage({ type: "account/state" }, ipc)).rejects.toThrow("ragon is not installed");
      await expect(accountMessage({ type: "account/lookPrimary", choice: "studio" }, ipc)).resolves.toMatchObject({ error: expect.stringContaining("not installed") });
    } finally {
      vi.unstubAllEnvs();
    }
  });

  it("says so when ragon is not installed, and refuses a message it does not route", async () => {
    const { ipc } = setup();
    await expect(accountMessage({ type: "account/state" }, ipc)).rejects.toThrow("ragon is not installed");
    await expect(accountMessage({ type: "account/delete" }, ipc)).rejects.toThrow("unknown account message");
  });
});

describe("a sign-in shared with the terminal and the editor", () => {
  const ANN = { reachable: true, accounts: true, setup: false, signedIn: true, user: "ann", apiKey: false, error: null, fingerprint: "BA78-16BF-8F01-CFEA-4141" };
  const OUT = { ...ANN, signedIn: false, user: null, fingerprint: null };
  /** The router with a launcher whose `login status` says `state`, which the test changes as a terminal would. */
  async function shared(first: object, run: (at: ReturnType<typeof setup> & { says: (state: object) => void; state: () => Promise<unknown> }) => Promise<void>) {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-shared-"));
    try {
      const file = path.join(home, "says.json");
      const says = (state: object) => fs.writeFileSync(file, JSON.stringify(state));
      says(first);
      const at = setup(nodeScript(home, "ragon", `console.log(require("fs").readFileSync(${JSON.stringify(file)}, "utf8"));`), path.join(home, "not-watched"));
      const state = () => accountMessage({ type: "account/state" }, at.ipc);
      await state();
      await run({ ...at, says, state });
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  }
  const restart = { channel: "work://restart", payload: null };
  const updated = { channel: "work://message", payload: { method: "account/updated", params: {} } };

  it("drops Admin's grant, a waiting company sign-in and the server when another person signs in elsewhere", () => shared(ANN, async ({ says, ipc, clear, delivered }) => {
    says({ ...ANN, user: "bob" });
    await ipc.follower.changed();
    expect(clear).toHaveBeenCalledTimes(1);
    expect(ipc.stopServer).toHaveBeenCalledTimes(1);
    expect(delivered).toEqual([restart]);
  }));

  it("signs the server out and tells the windows after a sign-out elsewhere", () => shared(ANN, async ({ says, ipc, clear, calls, delivered }) => {
    says(OUT);
    await ipc.follower.changed();
    expect(clear).toHaveBeenCalledTimes(1);
    expect(calls.map((call) => call.method)).toEqual(["account/logout"]);
    expect(ipc.stopServer).not.toHaveBeenCalled();
    expect(delivered).toEqual([updated]);
  }));

  it.each([
    { type: "account/signIn", mode: "signIn", username: "ada", password: "x" },
    { type: "account/replacePassword", username: "ada", password: "x", newPassword: "y" },
  ])("keeps the server and Admin's grant after this window's own $type", (message) => shared(OUT, async ({ says, ipc, state, clear, delivered }) => {
    await accountMessage(message, ipc);
    says({ ...ANN, user: "ada" });
    await ipc.follower.changed();
    await state();
    expect([clear.mock.calls, vi.mocked(ipc.stopServer).mock.calls, delivered]).toEqual([[], [], []]);
  }));

  it("signs out here once, and does not follow it", () => shared(ANN, async ({ says, ipc, clear, calls, delivered }) => {
    await accountMessage({ type: "account/signOut" }, ipc);
    says(OUT);
    await ipc.follower.changed();
    expect(calls.map((call) => call.method)).toEqual(["account/logout"]);
    expect(clear).toHaveBeenCalledTimes(1);
    expect(delivered).toEqual([]);
  }));

  it("takes another primary here once: one stop, and no restart of its own", () => shared(ANN, async ({ says, ipc, clear, delivered }) => {
    says({ ok: true, username: null, role: null, unlinked: [] });
    await accountMessage({ type: "account/usePrimary", choice: "studio", certificate: "a".repeat(64), replace: "n1" }, ipc);
    says({ ...ANN, accounts: false, signedIn: false, user: null, fingerprint: "0F0F-0F0F-0F0F-0F0F-0F0F" });
    await ipc.follower.changed();
    expect(ipc.stopServer).toHaveBeenCalledTimes(1);
    expect(clear).toHaveBeenCalledTimes(1);
    expect(delivered).toEqual([]);
  }));

  it("keeps the server through a company sign-in, before and after the server says that it worked", () => shared(OUT, async ({ says, ipc, delivered }) => {
    await accountMessage({ type: "account/companyStart" }, ipc);
    says(ANN);
    await ipc.follower.changed();
    companyEnded(ipc, { loginId: "login-1", success: true });
    expect(ipc.companyLogin.waiting).toBe(false);
    await ipc.follower.changed();
    expect(ipc.stopServer).not.toHaveBeenCalled();
    expect(delivered).toEqual([]);
  }));
});
