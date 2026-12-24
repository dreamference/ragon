// The window's account messages through the real router (ipc-account.ts, what main.ts's `handle`
// sends every `account/` message to), with the real CompanyLogin, vetting and sign-out behind it
// (fake-tests audit rows 99, 103). Before, these were cases of a switch inside Electron's main
// function that no test could reach, and company-login.test.ts called CompanyLogin directly.
import { describe, expect, it, vi } from "vitest";

import type { LoginAccountResponse } from "../../ui/src/protocol/v2/LoginAccountResponse";
import { CompanyLogin } from "./company-login";
import { accountMessage, type AccountIpc } from "./ipc-account";

const DEVICE = { type: "chatgptDeviceCode", loginId: "login-1", verificationUrl: "https://primary.example/device", userCode: "ABCD-1234" } satisfies LoginAccountResponse;

function setup() {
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
  const ipc: AccountIpc = {
    server,
    ragon: () => null,
    locale: () => "en-US",
    session: { signIn, state, adminSignIn, clear },
    companyLogin: new CompanyLogin(async (url) => void opened.push(url)),
    stopServer: vi.fn(),
  };
  return { calls, opened, signIn, adminSignIn, clear, ipc };
}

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

  it("keeps the server when a replaced primary was not trusted", async () => {
    const { ipc } = setup();
    // No ragon here, so nothing can be trusted; main-router.test.ts runs the yes.
    await expect(accountMessage({ type: "account/trustPrimary", certificate: "a".repeat(64) }, ipc)).resolves.toMatchObject({ ok: false });
    await expect(accountMessage({ type: "account/trustPrimary" }, ipc)).rejects.toThrow();
    expect(ipc.stopServer).not.toHaveBeenCalled();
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

  it("says so when ragon is not installed, and refuses a message it does not route", async () => {
    const { ipc } = setup();
    await expect(accountMessage({ type: "account/state" }, ipc)).rejects.toThrow("ragon is not installed");
    await expect(accountMessage({ type: "account/delete" }, ipc)).rejects.toThrow("unknown account message");
  });
});
