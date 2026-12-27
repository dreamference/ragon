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
  /** `thread/fork` requests waiting for their answer, by request id: the policy their thread goes back to. */
  private readonly forks = new Map<string, unknown>();
  /** Requests that carry the earlier policy back and wait for their answer, by request id. */
  private readonly restores = new Map<string, { thread: string; policy: unknown }>();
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

  /** Sets the policy an outgoing request carries; `mode`: it puts the thread's turns under "Approve for me". */
  outgoing(id: unknown, method: string | null, params: Record<string, unknown>, mode: boolean): void {
    const thread = params.threadId;
    if (typeof thread !== "string") return;
    if (method === "thread/fork") {
      // Read now: a restore of the source may be confirmed, and forgotten, before the fork is answered.
      if (this.before.has(thread)) this.forks.set(JSON.stringify(id), this.before.get(thread));
    } else if ((method === "turn/start" || method === "thread/settings/update") && mode) {
      // The mode again before a restore was answered: the thread still needs the way back.
      for (const [key, restore] of this.restores) if (restore.thread === thread) this.restores.delete(key);
      const policy = this.current.get(thread);
      if (!this.before.has(thread) && policy !== undefined && policy !== MODE_POLICY) this.keep(thread, policy);
      params.approvalPolicy = MODE_POLICY;
    } else if (method === "turn/start" || method === "thread/settings/update") {
      // A policy chosen here is the thread's own from now on. Otherwise the earlier one is sent until the server
      // has answered a request that carried it (`incoming`), so a turn that failed to start leaves nothing behind.
      if (params.approvalPolicy !== undefined && params.approvalPolicy !== null) this.keep(thread, undefined);
      else if ((method === "turn/start" || typeof params.permissions === "string") && this.before.has(thread)) {
        const policy = this.before.get(thread);
        params.approvalPolicy = policy;
        this.restores.set(JSON.stringify(id), { thread, policy });
      }
    }
  }

  /** Reads the policy from an opened thread's answer or a `thread/settings/updated` notification. */
  incoming(message: unknown): void {
    const value = record(message);
    const result = record(value?.result);
    const key = JSON.stringify(value?.id);
    const forked = this.forks.get(key);
    const restore = this.restores.get(key);
    if (value && !("method" in value)) {
      this.forks.delete(key);
      this.restores.delete(key);
    }
    if (restore && result) {
      // The server has the earlier policy again: sent once more, it would undo a later change made elsewhere.
      this.current.set(restore.thread, restore.policy);
      this.keep(restore.thread, undefined);
    }
    const thread = record(result?.thread)?.id;
    if (typeof thread === "string" && result?.approvalPolicy !== undefined) {
      this.current.set(thread, result.approvalPolicy);
      // A fork of a thread in the mode starts with the mode's policy: it goes back to the same one.
      if (forked !== undefined) this.keep(thread, forked);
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
