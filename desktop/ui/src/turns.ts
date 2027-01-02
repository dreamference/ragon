// What the composer asks of the server (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §2.3), as
// functions over the JSON-RPC client so a scripted stand-in can drive them (composer.test.ts): a
// message starts a turn, or, while one runs, steers it or waits in the thread's queue (the server
// starts the next queued message itself when the turn ends); Esc Esc takes the last message back;
// a fork copies the thread. Every method here is in ragon-rs/web/policy.json.

import type { RpcClient } from "./rpc";
import type { CollaborationMode } from "./protocol/CollaborationMode";
import type { ServerNotification } from "./protocol/ServerNotification";
import type { ThreadQueueListResponse } from "./protocol/v2/ThreadQueueListResponse";
import type { QueuedSubmission } from "./protocol/v2/QueuedSubmission";
import type { Thread } from "./protocol/v2/Thread";
import type { Turn } from "./protocol/v2/Turn";
import type { UserInput } from "./protocol/v2/UserInput";
import { lastUserTurn } from "./composer";
import { wellFormed } from "./diff";
import type { ThreadView, Update } from "./store";

/** Stops the turn and drops the messages that were waiting when Stop was requested. */
export async function interruptTurn(client: RpcClient, dispatch: (action: Update) => void, threadId: string, turnId: string) {
  const waiting: QueuedSubmission[] = [];
  let cursor: string | null = null;
  try {
    do {
      const page = await client.request("thread/queue/list", { threadId, cursor }) as ThreadQueueListResponse;
      waiting.push(...page.data);
      cursor = page.nextCursor ?? null;
    } while (cursor !== null);
  } finally {
    // A missing queue service must still let the user interrupt the turn.
    dispatch({ type: "advisorInterrupted", threadId, turnId, interrupted: true });
    await client.interruptTurn(threadId, turnId, () => {
      dispatch({ type: "advisorInterrupted", threadId, turnId, interrupted: false });
    }, () => Promise.all(waiting.map((item) => dropQueued(client, threadId, item))));
  }
}

export interface SendOptions {
  threadId: string;
  /** The turn running now, if any. */
  activeTurnId: string | null;
  input: UserInput[];
  /** The window's follow-up preference, for a message sent while a turn runs. */
  followUp: "steer" | "queue";
  permissions?: string | null;
  effort?: string | null;
  model?: string | null;
  /** The folder the turn runs in, when it is not the thread's own (a hand-off, DESKTOP_PARITY §2.6). */
  cwd?: string | null;
  /** Plan mode (§2.3), from composer.ts `collaborationMode`. */
  collaborationMode?: CollaborationMode | null;
  /** The message's own id, which the server keeps with it. */
  messageId?: string;
  /** Told the turn the message started, from the server's answer: its `turn/started` may come later. */
  onStarted?: (turn: Turn) => void;
}

export type Sent = "started" | "steered" | "queued";

/** A random id for a queued message, as `thread/queue/add` asks of its client. */
export function clientMessageId(): string {
  const random = typeof crypto !== "undefined" && "randomUUID" in crypto ? crypto.randomUUID() : `${Date.now().toString(16)}-${Math.random().toString(16).slice(2)}`;
  return random;
}

/** Sets the permissions of the turns that follow: a message already waiting takes them (tracker #1048). */
export async function setPermissions(client: RpcClient, threadId: string, permissions: string): Promise<void> {
  await client.request("thread/settings/update", { threadId, permissions });
}

/** What a thread's settings say, as a row of the picker; null: they name no profile, undefined: they say nothing of it. */
function namedPermissions(settings: unknown): string | null | undefined {
  const { activePermissionProfile: profile, approvalsReviewer: reviewer } = (settings ?? {}) as { activePermissionProfile?: { id?: unknown } | null; approvalsReviewer?: unknown };
  if (profile === undefined || profile === null) return profile;
  if (typeof profile.id !== "string") return undefined;
  // Only the workspace profile with a reviewer is Approve for me: that row would give a read-only chat more than it has.
  return profile.id === ":workspace" && (reviewer === "auto_review" || reviewer === "guardian_subagent") ? ":approve-for-me" : profile.id;
}

const NARROW_TO_WIDE = [":read-only", ":workspace", ":approve-for-me", ":danger-full-access"];

/** The one of two permissions that allows less. */
export function stricter(a: string, b: string): string {
  return NARROW_TO_WIDE.indexOf(a) <= NARROW_TO_WIDE.indexOf(b) ? a : b;
}

/** Each chat's permissions as the server confirmed them, and the picks it has not answered yet (tracker #1048). */
export class ThreadPermissions {
  private readonly confirmed = new Map<string, string>();
  private readonly picks = new Map<string, Promise<void>>();

  constructor(private readonly client: RpcClient, private readonly changed: () => void) {}

  get(threadId: string): string | undefined {
    return this.confirmed.get(threadId);
  }

  confirm(threadId: string, permissions: string | null): void {
    if (permissions === null) this.confirmed.delete(threadId);
    else this.confirmed.set(threadId, permissions);
    this.changed();
  }

  /** Reads an answer that opened a thread, or the settings of a `thread/settings/updated`. */
  read(threadId: string, settings: unknown): void {
    const permissions = namedPermissions(settings);
    if (permissions !== undefined) this.confirm(threadId, permissions);
  }

  /** Asks for others, one pick after the other. They are the chat's once the server took them; `refused` words its refusal. */
  pick(threadId: string, permissions: string, refused: (reason: string) => string): Promise<void> {
    const pick = this.settled(threadId).catch(() => {}).then(async () => {
      try {
        await setPermissions(this.client, threadId, permissions);
      } catch (error) {
        throw new Error(refused(error instanceof Error ? error.message : String(error)));
      }
      this.confirm(threadId, permissions);
    });
    this.picks.set(threadId, pick);
    const done = () => { if (this.picks.get(threadId) === pick) this.picks.delete(threadId); };
    pick.then(done, done);
    return pick;
  }

  /** Waits for the last pick; it fails when the server refused that one. */
  settled(threadId: string): Promise<void> {
    return this.picks.get(threadId) ?? Promise.resolve();
  }
}

export async function sendMessage(client: RpcClient, options: SendOptions): Promise<Sent> {
  const { threadId, activeTurnId, input } = options;
  const own = options.messageId ? { clientUserMessageId: options.messageId } : {};
  if (activeTurnId) {
    if (options.followUp === "queue") {
      // A queued message runs under the thread's settings of that moment, so the picked ones go first.
      if (options.permissions) await setPermissions(client, threadId, options.permissions);
      await client.request("thread/queue/add", { threadId, input, clientUserMessageId: options.messageId ?? clientMessageId() });
      return "queued";
    }
    await client.request("turn/steer", { threadId, input, expectedTurnId: activeTurnId, ...own });
    return "steered";
  }
  const answer = await client.request("turn/start", {
    threadId,
    input,
    ...own,
    ...(options.permissions ? { permissions: options.permissions } : {}),
    ...(options.effort ? { effort: options.effort } : {}),
    ...(options.model ? { model: options.model } : {}),
    ...(options.cwd ? { cwd: options.cwd } : {}),
    ...(options.collaborationMode ? { collaborationMode: options.collaborationMode } : {}),
  });
  if (answer?.turn) options.onStarted?.(answer.turn);
  return "started";
}

/** The thread's queued messages, oldest first. */
export async function listQueue(client: RpcClient, threadId: string): Promise<QueuedSubmission[]> {
  const answer = (await client.request("thread/queue/list", { threadId })) as { data?: QueuedSubmission[] };
  return answer.data ?? [];
}

/** Sends a queued message into the running turn now, and takes it out of the queue. */
export async function steerQueued(client: RpcClient, threadId: string, activeTurnId: string | null, item: QueuedSubmission): Promise<void> {
  if (activeTurnId) await client.request("turn/steer", { threadId, input: item.input, expectedTurnId: activeTurnId });
  else await client.request("thread/queue/start", { threadId, queuedSubmissionId: item.id });
  if (activeTurnId) await client.request("thread/queue/delete", { threadId, queuedSubmissionId: item.id });
}

export async function dropQueued(client: RpcClient, threadId: string, item: QueuedSubmission): Promise<void> {
  await client.request("thread/queue/delete", { threadId, queuedSubmissionId: item.id });
}

/**
 * A queued message with its words edited (DESKTOP_PARITY §4.5 item 22): the text inputs become the
 * new text, in the first one's place; images, skills and mentions stay as they were.
 */
export function editedInput(input: UserInput[], text: string): UserInput[] {
  const words: UserInput = { type: "text", text, text_elements: [] };
  const result: UserInput[] = [];
  let placed = false;
  for (const entry of input) {
    if (entry.type !== "text") {
      result.push(entry);
      continue;
    }
    if (!placed && text.trim()) result.push(words);
    placed = true;
  }
  if (!placed && text.trim()) result.unshift(words);
  return result;
}

/** The queue's order with one message moved up (-1) or down (1); null when it cannot move. */
export function movedQueue(ids: string[], id: string, by: -1 | 1): string[] | null {
  const at = ids.indexOf(id);
  const to = at + by;
  if (at < 0 || to < 0 || to >= ids.length) return null;
  const order = [...ids];
  [order[at], order[to]] = [order[to], order[at]];
  return order;
}

export async function updateQueued(client: RpcClient, threadId: string, item: QueuedSubmission, text: string): Promise<void> {
  const input = editedInput(item.input, text);
  if (input.length === 0) await client.request("thread/queue/delete", { threadId, queuedSubmissionId: item.id });
  else await client.request("thread/queue/update", { threadId, queuedSubmissionId: item.id, input });
}

export async function reorderQueued(client: RpcClient, threadId: string, ids: string[]): Promise<void> {
  await client.request("thread/queue/reorder", { threadId, queuedSubmissionIds: ids });
}

/**
 * A new thread from an earlier point of this one (DESKTOP_PARITY §4.5 item 22, DESKTOP_PARITY_CLAUDE
 * §4.6): through a turn, inclusive (Fork from here), or with the turns before it only (Edit in a new
 * thread, whose message then waits in the composer). The thread itself is left as it is.
 */
export async function forkAt(client: RpcClient, threadId: string, turnId: string, where: "through" | "before", model: string | null): Promise<Thread> {
  const params = where === "through" ? { threadId, lastTurnId: turnId, model } : { threadId, beforeTurnId: turnId, model };
  return ((await client.request("thread/fork", params)) as { thread: Thread }).thread;
}

/**
 * Takes the last message back (Esc Esc, `/edit`): the thread is reverted to before that turn, which
 * also undoes what the turn changed, and its text comes back for editing. Null when there is nothing
 * to take back or a turn is running.
 */
export async function takeBack(client: RpcClient, view: ThreadView): Promise<string | null> {
  if (view.activeTurnId) return null;
  const last = lastUserTurn(view);
  if (!last) return null;
  await client.request("thread/revert", { threadId: view.thread.id, beforeTurnId: last.turnId });
  return last.text;
}

/** A copy of the thread to continue in; the original stays as it is. */
export async function forkThread(client: RpcClient, threadId: string, model: string | null): Promise<Thread> {
  const answer = (await client.request("thread/fork", { threadId, model })) as { thread: Thread };
  return answer.thread;
}

/** Subscribes to the server's notifications; returns the unsubscribe. */
export type Listen = (listener: (notification: ServerNotification) => void) => () => void;

/**
 * One question in a throwaway thread (`ephemeral`, read-only, never asking for approval), answered
 * by the served model, for the window's own small jobs such as a commit message. Resolves with the
 * last thing the agent said.
 */
export async function askOnce(client: RpcClient, listen: Listen, options: { cwd: string; model: string | null; prompt: string; timeoutMs?: number }): Promise<string> {
  const started = await client.request("thread/start", { cwd: options.cwd, model: options.model, ephemeral: true, sandbox: "read-only", approvalPolicy: "never" });
  const threadId = started.thread.id;
  let said = "";
  let stop: () => void = () => {};
  let timer: ReturnType<typeof setTimeout> | undefined;
  const answered = new Promise<string>((resolve, reject) => {
    timer = setTimeout(() => {
      stop();
      reject(new Error("the model did not answer in time"));
    }, options.timeoutMs ?? 300_000);
    stop = listen((notification) => {
      if (notification.method === "item/completed" && notification.params.threadId === threadId && notification.params.item.type === "agentMessage") {
        said = notification.params.item.text;
      } else if (notification.method === "turn/completed" && notification.params.threadId === threadId) {
        clearTimeout(timer);
        stop();
        const turn = notification.params.turn;
        if (turn.error) return reject(new Error(turn.error.message));
        const last = [...turn.items].reverse().find((item) => item.type === "agentMessage");
        resolve(said || (last && last.type === "agentMessage" ? last.text : ""));
      }
    });
  });
  try {
    await client.request("turn/start", { threadId, input: [{ type: "text", text: options.prompt, text_elements: [] }] });
    return (await answered).trim();
  } finally {
    // A turn that could not start leaves no time-out behind to reject later.
    clearTimeout(timer);
    stop();
    client.request("thread/unsubscribe", { threadId }).catch(() => {});
  }
}

/** The instruction a generated commit message starts from (Settings › Git may replace it). */
export const COMMIT_PROMPT = "Write a git commit message for the staged changes below. The first line sums the change up in the imperative mood in at most 72 characters; if the change needs explaining, add a blank line and a short body that says why. Answer with the message alone: no quotes, no code fences, no commentary.";

/** A commit message from the diff, by the served model; the diff is cut to keep the question small. */
export async function commitMessage(client: RpcClient, listen: Listen, root: string, model: string | null, diff: string, prompt: string = COMMIT_PROMPT): Promise<string> {
  const cut = diff.length > 40_000 ? `${diff.slice(0, 40_000)}\n… (the rest of the diff is left out)` : diff;
  const answer = await askOnce(client, listen, { cwd: root, model, prompt: wellFormed(`${prompt}\n\n${cut}`) });
  return cleanMessage(answer);
}

/** A model's commit message without the fences or quotes it was asked to leave out. */
export function cleanMessage(text: string): string {
  return text.trim().replace(/^```[\w+.#-]*[^\S\n]*\n?/, "").replace(/\n?```$/, "").replace(/^"([\s\S]*)"$/, "$1").trim();
}
