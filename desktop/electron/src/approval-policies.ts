// The approval policy a thread had before "Approve for me" (server.ts). The mode asks for `on-request` on each
// turn, and the app-server keeps the last policy it was sent, so leaving the mode has to name the earlier one.
// It is kept on disk too: a thread left in the mode is still on `on-request` after the app restarts.
//
// The app-server writes a thread's settings down with a turn only. Left by `thread/settings/update` alone, the mode is
// back when the thread is next resumed, so the earlier policy is kept, and sent, until a turn has carried it. A policy
// somebody else sets meanwhile is newer than the one kept here and takes its place, whichever of the two asks more: it
// is the thread's own already, and sending the earlier one over it would undo somebody's choice.

import fs from "node:fs";
import path from "node:path";

import { replaceFileSync, syncAboveSync } from "./durable";

const MODE_POLICY = "on-request";
const MODE_REVIEWERS: readonly unknown[] = ["auto_review", "guardian_subagent"];

/** A policy to go back to. `left`: the thread left the mode, and no turn has carried the policy since. */
interface Earlier { policy: unknown; left: boolean }

const record = (value: unknown): Record<string, unknown> | null =>
  typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null;

/** A policy is a word or an object (`granular`). */
const same = (a: unknown, b: unknown): boolean => JSON.stringify(a) === JSON.stringify(b);

export class ApprovalPolicies {
  /** Each thread's policy as the server last named it. */
  private readonly current = new Map<string, unknown>();
  /** The policy to go back to, for a thread whose earlier policy was not the mode's own. */
  private readonly before = new Map<string, Earlier>();
  /** `thread/fork` requests waiting for their answer, by request id: the policy their thread goes back to. */
  private readonly forks = new Map<string, Earlier>();
  /**
   * Requests that carry a policy out of the mode and wait for their answer, by request id. `restores`: it is the
   * earlier one in a request that writes nothing down, so it is still to be sent with a turn.
   */
  private readonly sent = new Map<string, { thread: string; policy: unknown; restores: boolean }>();
  private readonly file: string;

  constructor(home: string) {
    this.file = path.join(home, "desktop-approval-policies.json");
    let saved: Record<string, unknown> | null = null;
    try {
      saved = record(JSON.parse(fs.readFileSync(this.file, "utf8")));
    } catch {
      // None saved yet, or unreadable: nothing to go back to.
    }
    for (const [thread, value] of Object.entries(saved ?? {})) {
      const earlier = record(value);
      if (earlier && "policy" in earlier) this.before.set(thread, { policy: earlier.policy, left: earlier.left === true });
      // Older builds stored the policy directly and kept it while the thread was in the mode.
      else if (typeof value === "string" || (earlier && "granular" in earlier)) this.before.set(thread, { policy: value, left: false });
    }
  }

  /** Sets the policy an outgoing request carries; `mode`: it puts the thread's turns under "Approve for me". */
  outgoing(id: unknown, method: string | null, params: Record<string, unknown>, mode: boolean): void {
    const thread = params.threadId;
    if (typeof thread !== "string") return;
    const earlier = this.before.get(thread);
    if (method === "thread/fork") {
      // A fork is out of the mode from the start (server.ts), so it takes the earlier policy along. Read now: a restore
      // of the source may be confirmed, and forgotten, before the fork is answered.
      if (earlier && (params.approvalPolicy === undefined || params.approvalPolicy === null)) {
        params.approvalPolicy = earlier.policy;
        this.forks.set(JSON.stringify(id), { policy: earlier.policy, left: true });
      }
    } else if ((method === "turn/start" || method === "thread/settings/update") && mode) {
      // The mode again before a restore was answered: the thread still needs the way back.
      this.forgetSent(thread);
      const policy = this.current.get(thread);
      if (earlier) this.keep(thread, { ...earlier, left: false });
      else if (policy !== undefined && policy !== MODE_POLICY) this.keep(thread, { policy, left: false });
      params.approvalPolicy = MODE_POLICY;
    } else if (method === "turn/start" || method === "thread/settings/update") {
      // A policy chosen here is the thread's own from now on. Otherwise the earlier one is sent until the server
      // has answered a turn that carried it (`incoming`), so a turn that failed to start leaves nothing behind.
      if (params.approvalPolicy !== undefined && params.approvalPolicy !== null) {
        this.keep(thread, undefined);
        // Known from the answer on: the notification that names it may come after the mode was entered.
        this.sent.set(JSON.stringify(id), { thread, policy: params.approvalPolicy, restores: false });
      } else if (earlier && (method === "turn/start" || typeof params.permissions === "string")) {
        params.approvalPolicy = earlier.policy;
        this.sent.set(JSON.stringify(id), { thread, policy: earlier.policy, restores: method !== "turn/start" });
      }
    }
  }

  /**
   * Reads the policy from an opened thread's answer or a `thread/settings/updated` notification. One that names the
   * mode for a thread that left it is changed on its way to the page: its next turn takes the thread out again.
   */
  incoming(message: unknown): void {
    const value = record(message);
    const result = record(value?.result);
    const key = JSON.stringify(value?.id);
    const forked = this.forks.get(key);
    const sent = this.sent.get(key);
    if (value && !("method" in value)) {
      this.forks.delete(key);
      this.sent.delete(key);
    }
    if (sent && result) {
      this.current.set(sent.thread, sent.policy);
      // Written down with the turn: sent once more, it would undo a later change made elsewhere.
      this.keep(sent.thread, sent.restores ? { policy: sent.policy, left: true } : undefined);
    }
    const thread = record(result?.thread)?.id;
    if (typeof thread === "string" && result) {
      this.named(thread, result);
      if (forked) this.keep(thread, forked);
    } else if (value?.method === "thread/settings/updated") {
      const params = record(value.params);
      const settings = record(params?.threadSettings);
      if (typeof params?.threadId === "string" && settings) this.named(params.threadId, settings);
    }
  }

  /** The server named a thread's settings: an echo of what this app sent, or a change made elsewhere. */
  private named(thread: string, settings: Record<string, unknown>): void {
    const policy = settings.approvalPolicy;
    if (policy === undefined) return;
    this.current.set(thread, policy);
    const earlier = this.before.get(thread);
    if (!earlier) return;
    const reviewed = MODE_REVIEWERS.includes(settings.approvalsReviewer);
    if (policy === MODE_POLICY && (reviewed || settings.approvalsReviewer === undefined)) {
      if (reviewed && earlier.left) settings.approvalsReviewer = "user";
    } else if (reviewed || !same(policy, earlier.policy)) {
      this.forgetSent(thread);
      this.keep(thread, undefined);
    }
  }

  private forgetSent(thread: string): void {
    for (const [key, sent] of this.sent) if (sent.thread === thread) this.sent.delete(key);
  }

  private keep(thread: string, earlier: Earlier | undefined): void {
    if (earlier === undefined ? !this.before.delete(thread) : same(this.before.get(thread), earlier)) return;
    if (earlier !== undefined) this.before.set(thread, earlier);
    try {
      syncAboveSync(path.dirname(this.file));
      replaceFileSync(this.file, JSON.stringify(Object.fromEntries(this.before)), { mode: 0o600 });
    } catch {
      // Without the file the policy is still restored, until the app is closed.
    }
  }
}
