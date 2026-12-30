import type { ChildProcessWithoutNullStreams } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { startProgram, type StartOptions } from "../../shared/leader";
import { ChildProcess } from "../../shared/server";
import { Asked, permits } from "../../ui/src/approval-scope";
import { socketStdio } from "./ssh-socket";
import { parseToml } from "./toml";

export function sshProjectsEnabled(home: string | null): boolean {
  if (!home) return false;
  try {
    const features = parseToml(fs.readFileSync(path.join(home, "config.toml"), "utf8")).features;
    return record(features).remote_sessions === true;
  } catch {
    return false;
  }
}

function record(value: unknown): Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

export function sshProjectTarget(host: unknown, cwd: unknown): { host: string; cwd: string } {
  if (typeof host !== "string" || !/^[a-zA-Z0-9_][a-zA-Z0-9_.-]{0,252}$/.test(host)) {
    throw new Error("Enter a host name or an alias from your SSH configuration.");
  }
  if (typeof cwd !== "string" || !cwd.startsWith("/") || cwd.length > 4096 || /[\u0000-\u001f\u007f]/u.test(cwd)) {
    throw new Error("Enter an absolute path on the SSH host.");
  }
  return { host, cwd };
}

const quote = (word: string) => "'" + word.replaceAll("'", "'\\''") + "'";
const cwdMarker = "RAGON_PROJECT_CWD=";
// The daemon runs a CLI package under Ragon's home and copies the CLI's own there on a first start. An
// installed Ragon is not a package, so that first start is refused: select the installed `ragon` instead.
// `current` is linked in one step and only where none exists, so a package stays and two windows can race.
const selectInstalled = [
  "select_installed() {",
  '  root=${CODEX_HOME:-$HOME/.ragon}/packages/app-server-daemon',
  '  [ ! -e "$root/current" ] && [ ! -L "$root/current" ] || return 0',
  '  own=ragon-$$; cli=$(command -v ragon) || return',
  '  mkdir -p "$root/$own/bin" && ln -s "$cli" "$root/$own/bin/codex" || return',
  '  ln -sn "$own" "$root/current" 2>/dev/null || rm -r "$root/$own"',
  "}",
].join("\n");
const start = "ragon app-server daemon start </dev/null >/dev/null";
const bootstrap = [
  selectInstalled,
  'cd -P "$1" || exit',
  'project_cwd=$PWD; cd "$HOME" || exit',
  'export PATH="$HOME/.local/bin:$PATH"',
  // Start also bootstraps a missing managed daemon. It reuses a running one, preserving active turns.
  `${start} || { select_installed && ${start}; } || exit`,
  `printf '${cwdMarker}%s\\n' "$project_cwd"`,
  "exec ragon app-server proxy",
].join("\n");

function sshArgs(host: string, cwd: string): string[] {
  return [
    "-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "-o", "ConnectTimeout=10",
    "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=2",
    "-o", "ClearAllForwardings=yes", "-o", "ForwardAgent=no", "-o", "ForwardX11=no",
    "-o", "PermitLocalCommand=no", "-o", "RemoteCommand=none", "-o", "ControlPath=none",
    "--", host, `sh -lc ${quote(bootstrap)} ragon-ssh-project ${quote(cwd)}`,
  ];
}

const spawnSocket = (file: string, args: string[], options: StartOptions) =>
  socketStdio(startProgram(file, args, options) as ChildProcessWithoutNullStreams, cwdMarker);

const approvalMethods = new Set(["item/commandExecution/requestApproval", "item/fileChange/requestApproval"]);

/** A project's proxy has its own request IDs, subscriptions and lifetime. */
export class SshProject {
  private child: ChildProcess | null = null;
  private cwd: string | null = null;
  private thread: string | null = null;
  private openRequest: string | null = null;
  private readonly lists = new Set<string>();
  private readonly threads = new Set<string>();
  private readonly subagents = new Set<string>();
  /** What each waiting approval asks, by id. */
  private readonly approvals = new Map<string, Record<string, unknown>>();
  /** What each of them asks for: what an answer is held to as it is written. */
  private readonly asked = new Asked();
  private failOpen: ((error: Error) => void) | null = null;

  constructor(
    private readonly home: string | null,
    private readonly message: (message: unknown) => void,
    private readonly disconnected: (detail: string) => void,
  ) {}

  async open(ssh: string, hostValue: unknown, cwdValue: unknown): Promise<string> {
    this.checkEnabled();
    if (this.child) throw new Error("This window already has an SSH project.");
    const { host, cwd } = sshProjectTarget(hostValue, cwdValue);
    return new Promise((resolve, reject) => {
      let diagnostic = "";
      const timer = setTimeout(() => {
        this.close();
      }, 45_000);
      this.failOpen = (error) => {
        clearTimeout(timer);
        reject(error);
      };
      const child = new ChildProcess({ file: ssh, args: sshArgs(host, cwd) }, {
        line: (line) => {
          if (this.cwd !== null) {
            this.receive(line);
          } else if (line.startsWith(cwdMarker)) {
            try {
              this.cwd = sshProjectTarget(host, line.slice(cwdMarker.length)).cwd;
            } catch {
              this.close("The SSH host returned an invalid project folder.");
              return;
            }
            this.failOpen = null;
            clearTimeout(timer);
            resolve(this.cwd);
          }
        },
        stderr: (line) => { if (line.trim()) diagnostic = line.slice(0, 400); },
        exit: () => {
          if (this.child !== child) return;
          const detail = diagnostic || "The SSH project disconnected.";
          const opening = this.failOpen;
          this.close(detail);
          if (!opening) this.disconnected(detail);
        },
      }, { spawn: spawnSocket });
      this.child = child;
      child.start();
    });
  }

  send(value: unknown): void {
    this.checkEnabled();
    if (!this.child?.running || this.cwd === null) throw new Error("The SSH project is disconnected.");
    const message = record(value);
    const id = message.id;
    const params = record(message.params);
    if (message.method === "initialized" && id === undefined) {
      this.write({ method: "initialized" });
      return;
    }
    if (!Number.isSafeInteger(id) && typeof id !== "string") throw new Error("Invalid SSH project request ID.");
    const key = JSON.stringify(id);
    switch (message.method) {
      case undefined: {
        const { decision } = record(message.result);
        const asked = this.approvals.get(key);
        if ((decision !== "accept" && decision !== "decline" && decision !== "cancel") || !asked) {
          throw new Error("This SSH approval is no longer waiting.");
        }
        if (decision === "accept" && !permits(asked, decision)) throw new Error("This SSH request does not take that answer.");
        // An approval is held to what its card showed, by the last message the host wrote.
        const refused = this.asked.refusal(message);
        if (refused) throw new Error(refused);
        this.approvals.delete(key);
        this.write({ id, result: { decision } });
        return;
      }
      case "initialize":
        this.request(id, message.method, { clientInfo: { name: "ragon-desktop-ssh", title: "Ragon Desktop", version: "1" }, capabilities: { experimentalApi: true } });
        return;
      case "thread/list":
        this.request(id, message.method, { cwd: this.cwd, cursor: typeof params.cursor === "string" ? params.cursor : null, limit: 50 });
        this.lists.add(key);
        return;
      case "thread/start":
      case "thread/resume": {
        if (this.openRequest !== null || this.thread !== null) throw new Error("Disconnect before opening another SSH thread.");
        const { threadId } = params;
        const resume = message.method === "thread/resume";
        if (resume && (typeof threadId !== "string" || !this.threads.has(threadId))) {
          throw new Error("Select a thread from this SSH project.");
        }
        this.request(id, message.method, {
          ...(resume ? { threadId } : {}),
          cwd: this.cwd,
          sandbox: "workspace-write",
          approvalPolicy: "on-request",
        });
        this.openRequest = key;
        return;
      }
      case "turn/start": {
        this.checkThread(params.threadId);
        const input = Array.isArray(params.input) && params.input.length === 1 ? record(params.input[0]) : {};
        if (input.type !== "text" || typeof input.text !== "string" || !input.text.trim()) throw new Error("Enter a text message.");
        this.request(id, message.method, { threadId: this.thread, input: [{ type: "text", text: input.text, text_elements: [] }] });
        return;
      }
      case "thread/backgroundTerminals/clean":
        this.checkThread(params.threadId);
        this.request(id, message.method, { threadId: this.thread });
        return;
      case "turn/interrupt":
        this.checkThread(params.threadId);
        if (typeof params.turnId !== "string") throw new Error("Missing turn ID.");
        this.request(id, message.method, { threadId: this.thread, turnId: params.turnId });
        return;
      default:
        throw new Error("This action is unavailable in an SSH project.");
    }
  }

  /** Ends an open project as a lost connection does, so its window is told; one still opening fails. */
  end(detail: string): void {
    const open = this.child !== null && this.failOpen === null;
    this.close(detail);
    if (open) this.disconnected(detail);
  }

  close(detail = "The SSH connection was closed or timed out."): void {
    const child = this.child;
    this.child = null;
    child?.stop();
    this.cwd = null;
    this.thread = null;
    this.openRequest = null;
    this.lists.clear();
    this.threads.clear();
    this.subagents.clear();
    this.approvals.clear();
    this.asked.clear();
    this.failOpen?.(new Error(detail));
    this.failOpen = null;
  }

  private checkEnabled(): void {
    if (!sshProjectsEnabled(this.home)) {
      this.end("Remote sessions are switched off.");
      throw new Error("SSH projects are disabled. Set features.remote_sessions to true in your Ragon configuration.");
    }
  }

  private checkThread(id: unknown): void {
    if (this.thread === null || id !== this.thread) throw new Error("Select an SSH project thread.");
  }

  private request(id: unknown, method: string, params: object): void {
    this.write({ id, method, params });
  }

  private write(message: object): void {
    if (!this.child?.write(message)) throw new Error("The SSH project is disconnected.");
  }

  private includesThread(id: unknown): boolean {
    return typeof id === "string" && (id === this.thread || this.subagents.has(id));
  }

  private receive(line: string): void {
    let value: unknown;
    try {
      value = JSON.parse(line);
    } catch {
      return;
    }
    const message = record(value);
    const key = JSON.stringify(message.id);
    const params = record(message.params);
    // What a request ends is over, whether or not this project can answer the newer one.
    for (const { id, thread } of this.asked.take(message)) {
      this.approvals.delete(JSON.stringify(id));
      if (this.includesThread(thread)) this.message({ method: "serverRequest/resolved", params: { threadId: thread, requestId: id } });
    }
    if (typeof message.method === "string") {
      const current = this.thread !== null && params.threadId === this.thread;
      const inProject = this.includesThread(params.threadId);
      if ("id" in message) {
        if (!inProject || !approvalMethods.has(message.method)) {
          this.child?.write({ id: message.id, error: { code: -32601, message: "This SSH project cannot answer that request." } });
          return;
        }
        this.approvals.set(key, params);
      } else {
        if (message.method === "thread/started") {
          const thread = record(params.thread);
          if (this.includesThread(thread.parentThreadId) && typeof thread.id === "string") this.subagents.add(thread.id);
        }
        const item = record(params.item);
        const itemNotice = message.method === "item/started" || message.method === "item/completed";
        if (inProject && itemNotice && item.type === "collabAgentToolCall" && item.tool === "spawnAgent" &&
            item.senderThreadId === params.threadId && Array.isArray(item.receiverThreadIds)) {
          for (const id of item.receiverThreadIds) if (typeof id === "string") this.subagents.add(id);
        }
        if (inProject && message.method === "serverRequest/resolved") {
          this.approvals.delete(JSON.stringify(params.requestId));
        }
        if (inProject && !current && (message.method === "turn/started" || message.method === "turn/completed")) {
          for (const [approval, pending] of this.approvals) {
            if (pending.threadId !== params.threadId || this.asked.seen(JSON.parse(approval))) continue;
            this.approvals.delete(approval);
            this.message({ method: "serverRequest/resolved", params: { threadId: pending.threadId, requestId: JSON.parse(approval) } });
          }
        }
        // The child can contribute approval evidence without changing the project's visible turn.
        const evidence = itemNotice && (item.type === "commandExecution" || item.type === "fileChange");
        if (!current && !(inProject && (evidence || message.method === "item/fileChange/patchUpdated" ||
            message.method === "serverRequest/resolved"))) return;
      }
    } else {
      const result = record(message.result);
      if (this.lists.delete(key) && Array.isArray(result.data)) {
        const threads = result.data.filter((entry) => record(entry).cwd === this.cwd);
        for (const entry of threads) {
          const { id } = record(entry);
          if (typeof id === "string") this.threads.add(id);
        }
        value = { ...message, result: { ...result, data: threads } };
      }
      if (key === this.openRequest) {
        this.openRequest = null;
        if (!message.error) {
          const thread = record(result.thread);
          if (typeof thread.id !== "string" || thread.cwd !== this.cwd) {
            this.message({ id: message.id, error: { code: -32000, message: "The agent did not open the selected remote folder." } });
            return;
          }
          this.thread = thread.id;
        }
      }
    }
    this.message(value);
  }
}
