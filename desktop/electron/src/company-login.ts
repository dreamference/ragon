// Company-account sign-in in the desktop window (specs/DREAMFERENCE_ENTERPRISE_AUTH.md §3, Desktop):
// the app-server's own device-code login (`account/login/start` with `chatgptDeviceCode`), which
// the primary's verification page completes after the person signs in with the company provider.
// The main process starts it, opens the verification page in the system browser and hands the
// window the code to compare; `account/login/completed` and `account/updated` reach the window
// from the server as they always do. Cancel and a timeout end it with `account/login/cancel`.
// No new grant, no listener here and no provider token: nothing but the server's request and the
// browser. No Electron, so this tests on its own.

import type { CompanyStartAnswer, Requester } from "../../shared/login";

/** The code and page lifetime of a device sign-in on the primary (15 minutes). */
export const COMPANY_TIMEOUT_MS = 15 * 60 * 1000;

/** What the window learns of a start. */
export type CompanyStart = CompanyStartAnswer;

type Answer = { result?: Record<string, unknown>; error?: { message?: unknown } };

const str = (value: unknown): string | null => (typeof value === "string" && value !== "" ? value : null);

/** An http or https address, else null: only that is handed to the system browser. */
export function webAddress(value: unknown): string | null {
  const text = str(value);
  if (!text) return null;
  try {
    const url = new URL(text);
    return url.protocol === "https:" || url.protocol === "http:" ? url.toString() : null;
  } catch {
    return null;
  }
}

/** One company sign-in at a time per window process. */
export class CompanyLogin {
  private attempt = 0;
  private loginId: string | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;

  constructor(
    private readonly open: (url: string) => Promise<void>,
    private readonly timeoutMs: number = COMPANY_TIMEOUT_MS,
    private readonly onTimeout: () => void = () => {},
  ) {}

  /** Starts the server's device-code login, opens its page, and returns the code to show. */
  async start(server: Requester): Promise<CompanyStart> {
    // A second press ends the first, so the server never holds two waiting codes of this window.
    const cancelling = this.cancel(server);
    const attempt = this.attempt;
    await cancelling;
    let expired = false;
    const ended = (): CompanyStart => ({ ok: false, messageKey: expired ? "CompanyTimedOut" : "CompanyDenied" });
    let answer: Answer;
    try {
      answer = (await server.request("account/login/start", { type: "chatgptDeviceCode" })) as Answer;
    } catch (error) {
      return attempt !== this.attempt ? ended() : { ok: false, message: error instanceof Error ? error.message : String(error) };
    }
    if (answer?.error) {
      if (attempt !== this.attempt) return ended();
      const message = str(answer.error.message);
      return message ? { ok: false, message } : { ok: false, messageKey: "CouldNotStart" };
    }
    const result = answer?.result;
    const loginId = str(result?.loginId);
    const userCode = str(result?.userCode);
    const url = webAddress(result?.verificationUrl);
    if (!result || result.type !== "chatgptDeviceCode" || !loginId || !userCode || !url) {
      return attempt !== this.attempt ? ended() : { ok: false, messageKey: "CompanyInvalidReply" };
    }
    if (attempt !== this.attempt) {
      await this.cancelId(server, loginId);
      return ended();
    }
    this.loginId = loginId;
    this.timer = setTimeout(() => {
      expired = true;
      void this.cancel(server);
      this.onTimeout();
    }, this.timeoutMs);
    try {
      await this.open(url);
    } catch (error) {
      if (attempt !== this.attempt) return ended();
      await this.cancel(server);
      return { ok: false, message: error instanceof Error ? error.message : String(error) };
    }
    if (attempt !== this.attempt || this.loginId !== loginId) return ended();
    return { ok: true, loginId, userCode, timeoutMs: this.timeoutMs };
  }

  /** Whether a sign-in is waiting. */
  get waiting(): boolean {
    return this.loginId !== null;
  }

  /** The login finished on its own (the server said so): forget it without cancelling. */
  finished(loginId: string | null): void {
    if (loginId === null || loginId === this.loginId) this.clear();
  }

  /** Cancels the waiting sign-in, if any; never throws. */
  async cancel(server: Requester): Promise<void> {
    const loginId = this.loginId;
    this.clear();
    if (!loginId) return;
    await this.cancelId(server, loginId);
  }

  private async cancelId(server: Requester, loginId: string): Promise<void> {
    try {
      await server.request("account/login/cancel", { loginId });
    } catch {
      // The server is gone or the login is already over: nothing waits either way.
    }
  }

  private clear(): void {
    ++this.attempt;
    this.loginId = null;
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
  }
}
