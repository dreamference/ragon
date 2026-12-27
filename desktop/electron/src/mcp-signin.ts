import fs from "node:fs/promises";
import path from "node:path";
import type { Requester } from "../../shared/login";
import { runRagon } from "./account";
import { webUrl } from "./links";
import { parseToml } from "./toml";
import { noRagon } from "./bridge";

export const MCP_SIGNIN_BLOCKED = "MCP server sign-in is unavailable while airgapped is on.";

type Context = { thread: string | null; cwd: string | null };
type Login = { url: string | null; context: Context };
type Answer = { error?: unknown; result?: { authorizationUrl?: unknown } };

function serverName(name: unknown): string {
  // A single, literal CLI argument on every platform, including through a Windows launcher wrapper.
  if (typeof name !== "string" || !/^[A-Za-z0-9_./:=@,+-]+$/.test(name)) {
    throw new Error("Invalid MCP server name.");
  }
  return name;
}

/** Desktop-only OAuth entry point. The app-server owns the callback and credential storage. */
export class McpSignin {
  private readonly logins = new Map<string, Login>();
  private readonly signingOut = new Set<string>();

  constructor(
    private readonly home: () => string | null,
    private readonly ragon: () => string | null,
    private readonly server: Requester,
    private readonly checkOnline: (context: Context) => Promise<void>,
    private readonly openBrowser: (url: string) => Promise<void>,
  ) {}

  async enabled(): Promise<boolean> {
    const home = this.home();
    if (!home) return false;
    try {
      const config = parseToml(await fs.readFile(path.join(home, "config.toml"), "utf8"));
      return (config.features as { desktop_mcp_signin?: unknown } | undefined)?.desktop_mcp_signin === true;
    } catch {
      return false;
    }
  }

  private async requireEnabled(): Promise<void> {
    if (!await this.enabled()) throw new Error("MCP server sign-in is switched off.");
  }

  async start(name: string, context: Context): Promise<string> {
    await this.requireEnabled();
    name = serverName(name);
    await this.checkOnline(context);
    const pending = this.logins.get(name);
    if (pending?.url) return pending.url;
    if (pending || this.signingOut.has(name)) throw new Error("An MCP server sign-in or sign-out is already in progress.");

    const login: Login = { url: null, context };
    this.logins.set(name, login);
    try {
      const answer = await this.server.request("mcpServer/oauth/login", { name, timeoutSecs: 180 }) as Answer;
      const url = webUrl(answer?.result?.authorizationUrl);
      if (answer?.error || !url) throw new Error("Could not start sign-in for this MCP server.");
      login.url = url;
      return url;
    } catch (error) {
      if (this.logins.get(name) === login) this.logins.delete(name);
      throw error;
    }
  }

  async open(name: string, context: Context): Promise<void> {
    await this.requireEnabled();
    const login = this.logins.get(serverName(name));
    if (!login?.url) throw new Error("Start MCP server sign-in again to open its browser page.");
    await this.checkOnline(login.context);
    if (context.thread !== login.context.thread || context.cwd !== login.context.cwd) await this.checkOnline(context);
    if (this.logins.get(name) !== login) throw new Error("This MCP server sign-in has ended.");
    await this.openBrowser(login.url);
  }

  finished(name: string): void {
    this.logins.delete(name);
  }

  reset(): void {
    this.logins.clear();
  }

  async signOut(name: string): Promise<void> {
    await this.requireEnabled();
    name = serverName(name);
    const ragon = this.ragon();
    if (!ragon) throw new Error(noRagon("Ragon is not installed."));
    if (this.logins.has(name) || this.signingOut.has(name)) throw new Error("An MCP server sign-in or sign-out is already in progress.");

    this.signingOut.add(name);
    try {
      // The launcher removes this server's saved credentials using the same store as OAuth login.
      await runRagon(ragon, ["mcp", "logout", "--", name], process.env).catch(() => {
        throw new Error("Could not remove the saved sign-in for this MCP server.");
      });
      const reply = await this.server.request("config/mcpServer/reload", {}) as Answer;
      if (reply?.error) throw new Error("The sign-in was removed. Restart Ragon to refresh its MCP connections.");
    } finally {
      this.signingOut.delete(name);
    }
  }
}
