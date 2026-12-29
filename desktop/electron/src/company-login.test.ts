import { describe, expect, it, vi } from "vitest";

import { CompanyLogin, webAddress } from "./company-login";

const started = { result: { type: "chatgptDeviceCode", loginId: "L1", verificationUrl: "https://primary.test/device", userCode: "ABCD-EFGH" } };

function server(answers: Record<string, unknown>) {
  const calls: Array<[string, unknown]> = [];
  return {
    calls,
    request: async (method: string, params: unknown) => {
      calls.push([method, params]);
      const answer = answers[method];
      if (answer instanceof Error) throw answer;
      return answer ?? {};
    },
  };
}

describe("company sign-in in the window", () => {
  it("starts the existing device-code login, opens its page and returns the code", async () => {
    const opened: string[] = [];
    const login = new CompanyLogin(async (url) => void opened.push(url));
    const s = server({ "account/login/start": started });
    expect(await login.start(s)).toEqual({ ok: true, loginId: "L1", userCode: "ABCD-EFGH", timeoutMs: 900_000 });
    expect(s.calls).toEqual([["account/login/start", { type: "chatgptDeviceCode" }]]);
    expect(opened).toEqual(["https://primary.test/device"]);
    expect(login.waiting).toBe(true);
    await login.cancel(s);
  });

  it("opens only a web address and refuses an answer it does not understand", async () => {
    expect(webAddress("file:///etc/passwd")).toBeNull();
    expect(webAddress("javascript:alert(1)")).toBeNull();
    const opened: string[] = [];
    const login = new CompanyLogin(async (url) => void opened.push(url));
    const odd = { result: { ...started.result, verificationUrl: "ftp://x/y" } };
    expect(await login.start(server({ "account/login/start": odd }))).toEqual({ ok: false, messageKey: "CompanyInvalidReply" });
    expect(opened).toEqual([]);
    expect(login.waiting).toBe(false);
  });

  it("cancel tells the server and forgets the login", async () => {
    const login = new CompanyLogin(async () => {});
    const s = server({ "account/login/start": started });
    await login.start(s);
    await login.cancel(s);
    expect(s.calls.at(-1)).toEqual(["account/login/cancel", { loginId: "L1" }]);
    expect(login.waiting).toBe(false);
    await login.cancel(s);
    expect(s.calls.filter(([method]) => method === "account/login/cancel")).toHaveLength(1);
  });

  it("a timeout cancels the login and says so", async () => {
    vi.useFakeTimers();
    try {
      const onTimeout = vi.fn();
      const login = new CompanyLogin(async () => {}, 1000, onTimeout);
      const s = server({ "account/login/start": started });
      await login.start(s);
      await vi.advanceTimersByTimeAsync(1001);
      expect(s.calls.at(-1)).toEqual(["account/login/cancel", { loginId: "L1" }]);
      expect(onTimeout).toHaveBeenCalledOnce();
    } finally {
      vi.useRealTimers();
    }
  });

  it("a finished login is not cancelled later", async () => {
    const login = new CompanyLogin(async () => {});
    const s = server({ "account/login/start": started });
    await login.start(s);
    login.finished("L1");
    await login.cancel(s);
    expect(s.calls.map(([method]) => method)).toEqual(["account/login/start"]);
  });

  it("the completion of another login leaves this one waiting", async () => {
    const login = new CompanyLogin(async () => {});
    const s = server({ "account/login/start": started });
    await login.start(s);
    login.finished("L0");
    expect(login.waiting).toBe(true);
    login.finished("L1");
    expect(login.waiting).toBe(false);
  });

  it("a server error is the answer, and a failed page open cancels", async () => {
    const login = new CompanyLogin(async () => {
      throw new Error("no browser");
    });
    const s = server({ "account/login/start": started });
    expect(await login.start(s)).toEqual({ ok: false, message: "no browser" });
    expect(s.calls.at(-1)).toEqual(["account/login/cancel", { loginId: "L1" }]);
    const offline = server({ "account/login/start": new Error("offline") });
    expect(await login.start(offline)).toEqual({ ok: false, message: "offline" });
    const failing = server({ "account/login/start": { error: { message: "refused" } } });
    expect(await new CompanyLogin(async () => {}).start(failing)).toEqual({ ok: false, message: "refused" });
  });

  it("two presses before the first answer leave one waiting code: the first is cancelled", async () => {
    let n = 0;
    const calls: Array<[string, unknown]> = [];
    const s = {
      calls,
      request: async (method: string, params: unknown) => {
        calls.push([method, params]);
        if (method !== "account/login/start") return {};
        n += 1;
        const id = `L${n}`;
        await new Promise((resolve) => setTimeout(resolve, 5));
        return { result: { ...started.result, loginId: id } };
      },
    };
    const login = new CompanyLogin(async () => undefined, 60_000);
    const [a, b] = await Promise.all([login.start(s), login.start(s)]);
    expect([a.ok, b.ok]).toEqual([false, true]);
    const cancelled = calls.filter(([m]) => m === "account/login/cancel").map(([, p]) => (p as { loginId: string }).loginId);
    expect(cancelled).toEqual(["L1"]);
    await login.cancel(s);
    expect(calls.filter(([m]) => m === "account/login/cancel").map(([, p]) => (p as { loginId: string }).loginId)).toEqual(["L1", "L2"]);
  });
});
