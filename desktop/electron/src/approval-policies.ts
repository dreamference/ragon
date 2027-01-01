// The approval policy a thread had before "Approve for me" (server.ts). The mode asks for `on-request` on each
// turn, and the app-server keeps the last policy it was sent, so leaving the mode has to name the earlier one.
// It is kept on disk too: a thread left in the mode is still on `on-request` after the app restarts.

import fs from "node:fs";
import path from "node:path";

import { replaceFileSync, syncAboveSync } from "./durable";

const MODE_POLICY = "on-request";

const record = (value: unknown): Record<string, unknown> | null =>
  typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null;

export class ApprovalPolicies {
  /** Each thread's policy as the server last named it. */
  private readonly current = new Map<string, unknown>();
  /** The policy to go back to, for a thread whose earlier policy was not the mode's own. */
  private readonly before: Map<string, unknown>;
  /** `thread/fork` requests waiting for their answer, by request id: the thread they fork. */
  private readonly forks = new Map<string, string>();
  private readonly file: string;

  constructor(home: string) {
    this.file = path.join(home, "desktop-approval-policies.json");
    let saved: Record<string, unknown> | null = null;
    try {
      saved = record(JSON.parse(fs.readFileSync(this.file, "utf8")));
    } catch {
      // None saved yet, or unreadable: nothing to go back to.
    }
    this.before = new Map(Object.entries(saved ?? {}));
  }

  /** Sets the policy an outgoing request carries; `mode`: this turn runs under "Approve for me". */
  outgoing(id: unknown, method: string | null, params: Record<string, unknown>, mode: boolean): void {
    const thread = params.threadId;
    if (typeof thread !== "string") return;
    if (method === "thread/fork") {
      this.forks.set(JSON.stringify(id), thread);
    } else if (method === "turn/start" && mode) {
      const policy = this.current.get(thread);
      if (!this.before.has(thread) && policy !== undefined && policy !== MODE_POLICY) this.keep(thread, policy);
      params.approvalPolicy = MODE_POLICY;
    } else if (method === "turn/start" || method === "thread/settings/update") {
      // A policy chosen here is the thread's own from now on. Otherwise the earlier one is sent with every turn,
      // so a turn that failed to start leaves nothing behind.
      if (params.approvalPolicy !== undefined && params.approvalPolicy !== null) this.keep(thread, undefined);
      else if (method === "turn/start" && this.before.has(thread)) params.approvalPolicy = this.before.get(thread);
    }
  }

  /** Reads the policy from an opened thread's answer or a `thread/settings/updated` notification. */
  incoming(message: unknown): void {
    const value = record(message);
    const result = record(value?.result);
    const key = JSON.stringify(value?.id);
    const source = this.forks.get(key);
    if (value && "id" in value) this.forks.delete(key);
    const thread = record(result?.thread)?.id;
    if (typeof thread === "string" && result?.approvalPolicy !== undefined) {
      this.current.set(thread, result.approvalPolicy);
      // A fork of a thread in the mode starts with the mode's policy: it goes back to the same one.
      if (source !== undefined && this.before.has(source)) this.keep(thread, this.before.get(source));
    } else if (value?.method === "thread/settings/updated") {
      const params = record(value.params);
      const policy = record(params?.threadSettings)?.approvalPolicy;
      if (typeof params?.threadId === "string" && policy !== undefined) this.current.set(params.threadId, policy);
    }
  }

  private keep(thread: string, policy: unknown): void {
    if (policy === undefined ? !this.before.delete(thread) : this.before.get(thread) === policy) return;
    if (policy !== undefined) this.before.set(thread, policy);
    try {
      syncAboveSync(path.dirname(this.file));
      replaceFileSync(this.file, JSON.stringify(Object.fromEntries(this.before)), { mode: 0o600 });
    } catch {
      // Without the file the policy is still restored, until the app is closed.
    }
  }
}
