// What the Work window shows, as a pure function of what the server said
// (specs/DREAMFERENCE_RAGON_DESKTOP.md §6.1–§6.3). No I/O here: App.tsx feeds the reducer the
// bridge's events and the answers to its requests, and the tests feed it a scripted session.

import type { RequestId } from "./protocol/RequestId";
import type { ErrorNotification } from "./protocol/v2/ErrorNotification";
import type { ServerNotification } from "./protocol/ServerNotification";
import type { ServerRequest } from "./protocol/ServerRequest";
import type { PermissionProfileSummary } from "./protocol/v2/PermissionProfileSummary";
import type { ItemGuardianApprovalReviewCompletedNotification } from "./protocol/v2/ItemGuardianApprovalReviewCompletedNotification";
import type { QueuedSubmission } from "./protocol/v2/QueuedSubmission";
import type { ThreadGoal } from "./protocol/v2/ThreadGoal";
import type { Thread } from "./protocol/v2/Thread";
import type { ThreadItem } from "./protocol/v2/ThreadItem";
import type { ThreadTokenUsage } from "./protocol/v2/ThreadTokenUsage";
import type { Turn } from "./protocol/v2/Turn";
import type { TurnError } from "./protocol/v2/TurnError";
import type { TurnPlanStep } from "./protocol/v2/TurnPlanStep";
import type { TurnStatus } from "./protocol/v2/TurnStatus";

import type { AdvisorProgress } from "./rpc";
import { isAdvisorHook } from "./advisor";
import { changeLines } from "./approval-scope";
import { isAskThread } from "./ask";
import { turnErrorText } from "./composer";
import { isContextText, withoutContext } from "./projects";

export interface TurnView {
  id: string;
  status: TurnStatus;
  items: ThreadItem[];
  error: TurnError | null;
  /** When the turn ended (Unix seconds), or began; the time shown under its reply. */
  at?: number | null;
  /** How long the turn ran (milliseconds), once it ended: the "Worked for 4s" line above its answer. */
  durationMs?: number | null;
  /** The turn's whole diff, from `turn/diff/updated`. */
  diff: string | null;
  /** The agent's plan as a checklist, from `turn/plan/updated` (DESKTOP §16 B3); the latest replaces the last. */
  checklist?: Checklist | null;
  /** Each MCP tool call's progress messages, by item id (`item/mcpToolCall/progress`, DESKTOP §16 B11). */
  progress?: Record<string, string[]>;
  advisor?: AdvisorEntry[];
  advisorInterrupted?: boolean;
  /** The advisor's hook runs that ended and did not start again: a preview that arrives late is not shown. */
  advisorEnded?: string[];
  approvalReviews?: Record<string, Pick<ItemGuardianApprovalReviewCompletedNotification, "action" | "review">>;
  /** The turn's place in the primary's queue while all seats are taken (`queueLine`); any other news of the turn ends it. */
  waiting?: string | null;
  /** Ragon's line that the model node has sent nothing for a while (`isNodeQuiet`); the turn's next news ends it, a retry does not. */
  quiet?: string | null;
  /** Why Ragon stopped the turn when its model node fell silent, and how to go on (`NODE_SILENT`). */
  stopped?: string | null;
}

/** One consult's answer, or its preview. Every Stop consult of a turn has the same hook run id. */
export interface AdvisorEntry {
  id: string;
  startedAt?: bigint;
  text: string;
  complete: boolean;
}

/** How the launcher's line begins when it stops a turn (`STOPPED` in ragon-rs/src/node_silence.rs). */
export const NODE_SILENT = "The turn was stopped: ";

/** The launcher's line, once a turn, that its model node is silent (`shown` in ragon-rs/src/node_silence.rs). */
function isNodeQuiet(message: string): boolean {
  return message.startsWith("Waiting for ") && message.includes(": nothing received for ");
}

const ADVISOR_FINDING = "Advisor finding about your task. Check it against the code; you may reject it.\n";

/** The agent's to-do list for a turn: its steps with their status, and why it changed, if it said. */
export interface Checklist {
  explanation: string | null;
  steps: TurnPlanStep[];
}

export interface ThreadView {
  thread: Thread;
  turns: TurnView[];
  /** The turn running now, which a new message steers and Stop interrupts. */
  activeTurnId: string | null;
  usage: ThreadTokenUsage | null;
  /** The thread's own line while it stands on an error (`pauseLine`): kept from `error` when no turn holds it. */
  pause?: ThreadPause | null;
  /** The thread came back from systemError, or its server exited during a turn: what ran meanwhile never reached this window, so it is read again. */
  stale?: boolean;
  /** The turn that was running here when the thread came back or its server exited: the read settles it, and only it. */
  lostTurnId?: string | null;
}

/**
 * Why a thread stands still. `retrying` is Codex's `error` with `willRetry`, which the primary's
 * router sends after `thread/status/changed` systemError when the session's node is unreachable:
 * the session is paused, its input kept, and it goes on when the node returns (S25). Otherwise the
 * line is a failure that names no turn (turnId "").
 */
export interface ThreadPause {
  message: string;
  retrying: boolean;
}

export interface PendingRequest {
  id: RequestId;
  method: ServerRequest["method"];
  params: ServerRequest["params"];
  threadId: string | null;
}

export type ServerStatus = "stopped" | "starting" | "ready" | "exited";

/** How the requests still waiting fail when `ragon app-server` exits (App.tsx), and so how their
 * notices begin: a server that is ready again takes them back. */
export const SERVER_EXITED = "the agent's server exited";

export interface WorkState {
  server: ServerStatus;
  /** The launcher's own messages: the wait for the model server, shown on the start-up screen. */
  stderr: string[];
  /** Lines on the protocol channel that were not protocol messages. */
  protocolErrors: string[];
  threads: Record<string, ThreadView>;
  selected: string | null;
  requests: PendingRequest[];
  notices: string[];
  /** Each thread's queued follow-ups (`thread/queue/list`), refreshed on `thread/queue/changed`. */
  queues: Record<string, QueuedSubmission[]>;
  /** Why Ragon stopped a turn, by turn id (`readStops`). */
  stops: Record<string, string>;
  /** Each thread's goal (`thread/goal/get`, `thread/goal/updated`, `thread/goal/cleared`). */
  goals: Record<string, ThreadGoal | null>;
  /** The advisor's hook runs in flight (run id -> thread id): the Advisor line says "waiting" while one runs. */
  advisorRuns: Record<string, string>;
}

export const initialState: WorkState = {
  server: "stopped",
  stderr: [],
  protocolErrors: [],
  threads: {},
  selected: null,
  requests: [],
  notices: [],
  advisorRuns: {},
  queues: {},
  stops: {},
  goals: {},
};

const STOPS_KEY = "ragon.work.stops";
const STOPS_KEPT = 100;

/** Why Ragon stopped each turn (`NODE_SILENT`), by turn id, as this window or an earlier one kept it: the server's history has no warnings. */
export function readStops(): Record<string, string> {
  try {
    const kept: unknown = JSON.parse(localStorage.getItem(STOPS_KEY) ?? "{}");
    if (typeof kept !== "object" || kept === null) return {};
    return Object.fromEntries(Object.entries(kept).filter((entry): entry is [string, string] => typeof entry[1] === "string"));
  } catch {
    return {};
  }
}

/** Keeps `stops` for the next window, with those another window kept meanwhile; the latest `STOPS_KEPT` stay. */
export function keepStops(stops: Record<string, string>): void {
  if (Object.keys(stops).length === 0) return;
  try {
    localStorage.setItem(STOPS_KEY, JSON.stringify(Object.fromEntries(Object.entries({ ...readStops(), ...stops }).slice(-STOPS_KEPT))));
  } catch {
    // No storage, or a full one: the line then lasts as long as the window.
  }
}

export type Action =
  | { type: "server"; status: ServerStatus }
  | { type: "stderr"; line: string }
  | { type: "protocolError"; line: string }
  | { type: "threads"; list: Thread[] }
  | { type: "opened"; thread: Thread }
  /** The answer to a read of a thread selected when it was asked for: its content only, since the window may show another by now. */
  | { type: "loaded"; thread: Thread }
  /** A thread read again after it came back from systemError (`stale`): laid over what is known, the selection unchanged. */
  | { type: "reread"; thread: Thread }
  | { type: "select"; threadId: string | null }
  | { type: "notification"; notification: ServerNotification }
  | { type: "advisorProgress"; progress: AdvisorProgress }
  | { type: "advisorInterrupted"; threadId: string; turnId: string; interrupted: boolean }
  | { type: "serverRequest"; request: ServerRequest }
  | { type: "answered"; id: RequestId }
  | { type: "archived"; threadId: string }
  | { type: "notice"; message: string }
  | { type: "queue"; threadId: string; items: QueuedSubmission[] }
  | { type: "goal"; threadId: string; goal: ThreadGoal | null }
  | { type: "dismissNotice"; index: number }
  /** Takes back a notice whose cause is gone (a folder now named), wherever it is in the list. */
  | { type: "dropNotice"; message: string };

const STDERR_KEPT = 200;

const sameId = (a: RequestId, b: RequestId): boolean => JSON.stringify(a) === JSON.stringify(b);

function turnView(turn: Turn): TurnView {
  return { id: turn.id, status: turn.status, items: [...turn.items], error: turn.error, diff: null, at: turn.completedAt ?? turn.startedAt ?? null, durationMs: turn.durationMs ?? null };
}

function emptyView(raw: Thread): ThreadView {
  const thread = cleanPreview(raw);
  return { thread, turns: thread.turns.map(turnView), activeTurnId: activeTurn(thread.turns), usage: null };
}

/** A thread whose preview (its first message, as the server has it) loses the project context the window added (projects.ts). */
function cleanPreview(thread: Thread): Thread {
  return thread.preview && thread.preview.includes("<project_context>") ? { ...thread, preview: withoutContext(thread.preview) } : thread;
}

function activeTurn(turns: Pick<Turn, "id" | "status">[]): string | null {
  return turns.find((turn) => turn.status === "inProgress")?.id ?? null;
}

/**
 * A snapshot of a thread (`thread/resume`, `thread/read`) laid over what this window already holds
 * of it. A snapshot taken while the thread runs can miss what streamed meanwhile, so each turn
 * keeps the items only the window has, the longer text of an answer both have, and its diff, and
 * a running turn the snapshot does not list yet stays. Turns the snapshot dropped otherwise (a
 * revert) go. The vendor's app fixed the same losses (26.928, 26.930: earlier answers stay visible,
 * reopening a running chat loses nothing).
 */
export function mergedTurns(snapshot: TurnView[], known: TurnView[]): TurnView[] {
  const knownById = new Map(known.map((turn) => [turn.id, turn]));
  const merged = snapshot.map((turn) => {
    const before = knownById.get(turn.id);
    if (!before) return turn;
    const listed = new Set(turn.items.map((item) => item.id));
    const items = turn.items.map((item) => {
      const streamed = before.items.find((existing) => existing.id === item.id);
      const longer = streamed?.type === "agentMessage" && item.type === "agentMessage" && streamed.text.length > item.text.length;
      return longer ? streamed : item;
    });
    return {
      ...turn,
      items: [...items, ...before.items.filter((item) => !listed.has(item.id))],
      diff: turn.diff ?? before.diff,
      checklist: turn.checklist ?? before.checklist ?? null,
      advisor: before.advisor?.filter((entry) => entry.complete || turn.status === "inProgress"),
      advisorInterrupted: before.advisorInterrupted,
      advisorEnded: before.advisorEnded,
      stopped: before.stopped,
      ...(turn.status === "inProgress" ? { waiting: before.waiting, quiet: before.quiet } : {}),
      approvalReviews: turn.approvalReviews ?? before.approvalReviews,
    };
  });
  const inSnapshot = new Set(snapshot.map((turn) => turn.id));
  return [...merged, ...known.filter((turn) => turn.status === "inProgress" && !inSnapshot.has(turn.id))];
}

// Turn-only updates replace the view record while keeping its chat metadata.
const metadataByThreads = new WeakMap<WorkState["threads"], Thread[]>();

export function threadMetadata(threads: WorkState["threads"]): Thread[] {
  let metadata = metadataByThreads.get(threads);
  if (!metadata) {
    metadata = Object.values(threads).map((view) => view.thread);
    metadataByThreads.set(threads, metadata);
  }
  return metadata;
}

/** A thread whose running turn went out of this window's sight, with its node or its server: no longer running here, and read again, which settles the turn. */
function lostView(view: ThreadView): ThreadView {
  return { ...view, activeTurnId: null, stale: true, lostTurnId: view.activeTurnId ?? view.lostTurnId ?? null };
}

/** Applies `change` to the thread `threadId`, if this window knows it. */
function withThread(state: WorkState, threadId: string, change: (view: ThreadView) => ThreadView): WorkState {
  const view = state.threads[threadId];
  if (!view) return state;
  const next = change(view);
  const threads = { ...state.threads, [threadId]: next };
  const metadata = metadataByThreads.get(state.threads);
  if (metadata && next.thread === view.thread) metadataByThreads.set(threads, metadata);
  return { ...state, threads };
}

/** Applies `change` to the turn `turnId`, creating it when a notification names a turn not yet seen. */
function withTurn(view: ThreadView, turnId: string, change: (turn: TurnView) => TurnView): ThreadView {
  const index = view.turns.findIndex((turn) => turn.id === turnId);
  const turns = [...view.turns];
  if (index < 0) {
    turns.push(change({ id: turnId, status: "inProgress", items: [], error: null, diff: null }));
  } else {
    turns[index] = change(turns[index].waiting || turns[index].quiet ? { ...turns[index], waiting: null, quiet: null } : turns[index]);
  }
  return { ...view, turns };
}

function upsertItem(turn: TurnView, item: ThreadItem): TurnView {
  const index = turn.items.findIndex((existing) => existing.id === item.id);
  const items = [...turn.items];
  if (index < 0) items.push(item);
  else items[index] = item;
  return { ...turn, items };
}

function editItem(turn: TurnView, itemId: string, change: (item: ThreadItem) => ThreadItem): TurnView {
  const index = turn.items.findIndex((existing) => existing.id === itemId);
  if (index < 0) return turn;
  const items = [...turn.items];
  items[index] = change(items[index]);
  return { ...turn, items };
}

function appendAt(list: string[], index: number, delta: string): string[] {
  const next = [...list];
  while (next.length <= index) next.push("");
  next[index] += delta;
  return next;
}

/**
 * A thread's first question becomes its preview here as it is sent, as ragon's thread/list has it
 * after a restart: a new thread is titled by it at once, not "New thread" until the app restarts.
 */
function withPreview(view: ThreadView, item: ThreadItem): ThreadView {
  if (view.thread.preview || item.type !== "userMessage") return view;
  const text = item.content.map((input) => (input.type === "text" && !isContextText(input.text) ? input.text : "")).join(" ").trim();
  return text ? { ...view, thread: { ...view.thread, preview: text } } : view;
}

function onNotification(state: WorkState, notification: ServerNotification): WorkState {
  switch (notification.method) {
    case "thread/started": {
      const thread = notification.params.thread;
      if (state.threads[thread.id]) return state;
      return { ...state, threads: { ...state.threads, [thread.id]: emptyView(thread) } };
    }
    case "thread/status/changed": {
      // Any new status drops the line: the router sends systemError first and its line after it.
      // A thread that leaves systemError for a status that is not running (the node is back and the
      // session resumed) is no longer running here either; what it did meanwhile is read again (App.tsx).
      const { threadId, status } = notification.params;
      return withThread(state, threadId, (view) => {
        const back = view.thread.status.type === "systemError" && status.type !== "systemError" && status.type !== "active";
        const changed = { ...view, thread: { ...view.thread, status }, pause: null };
        return back ? lostView(changed) : changed;
      });
    }
    case "thread/name/updated": {
      const { threadId, threadName } = notification.params;
      return withThread(state, threadId, (view) => ({ ...view, thread: { ...view.thread, name: threadName ?? null } }));
    }
    case "thread/project/updated": {
      // A thread moved into a project or out of one (projects.ts; `thread/metadata/update`, or a project deleted elsewhere).
      const { threadId, projectId } = notification.params;
      return withThread(state, threadId, (view) => ({ ...view, thread: { ...view.thread, projectId: projectId ?? null } }));
    }
    case "turn/started": {
      const { threadId, turn } = notification.params;
      return withThread(state, threadId, (view) => ({
        ...withTurn(view, turn.id, (existing) => ({ ...existing, status: turn.status, error: turn.error, at: turn.startedAt ?? existing.at ?? null })),
        activeTurnId: turn.id,
      }));
    }
    case "turn/completed": {
      const { threadId, turn } = notification.params;
      return withThread(state, threadId, (view) => ({
        ...withTurn(view, turn.id, (existing) => ({
          ...existing,
          status: turn.status,
          error: turn.error,
          at: turn.completedAt ?? Math.floor(Date.now() / 1000),
          durationMs: turn.durationMs ?? existing.durationMs ?? null,
          advisor: existing.advisor?.filter((entry) => entry.complete),
          // ragon's completion lists only some of the turn's items (the answer); every item streamed
          // during the turn stays, each one the completion names is updated in place, new ones last.
          items: turn.items.reduce((items, item) => upsertItem({ ...existing, items }, item).items, existing.items),
        })),
        activeTurnId: view.activeTurnId === turn.id ? null : view.activeTurnId,
      }));
    }
    case "item/autoApprovalReview/completed": {
      const { threadId, turnId, reviewId, review, action } = notification.params;
      return withThread(state, threadId, (view) => withTurn(view, turnId, (turn) => ({
        ...turn,
        approvalReviews: { ...turn.approvalReviews, [reviewId]: { review, action } },
      })));
    }
    case "item/started":
    case "item/completed": {
      const { threadId, turnId, item } = notification.params;
      if (!turnId || !item) return state;
      return withThread(state, threadId, (view) => withPreview(withTurn(view, turnId, (turn) => upsertItem(turn, item)), item));
    }
    case "item/fileChange/patchUpdated": {
      // The list replaces the item's own; one that cannot be read is no list for the transcript.
      const { threadId, turnId, itemId, changes } = notification.params;
      if (!turnId) return state;
      return withThread(state, threadId, (view) => withTurn(view, turnId, (turn) =>
        editItem(turn, itemId, (item) => (item.type === "fileChange" && changeLines(changes).length ? { ...item, changes } : item))));
    }
    case "item/agentMessage/delta": {
      const { threadId, turnId, itemId, delta } = notification.params;
      return withThread(state, threadId, (view) =>
        withTurn(view, turnId, (turn) => {
          // A resumed turn's snapshot may omit an answer that is still streaming.
          if (turn.status === "inProgress" && !turn.items.some((item) => item.id === itemId)) {
            return upsertItem(turn, {
              type: "agentMessage", id: itemId, text: delta, phase: null,
              memoryCitation: null, delivery: null, questions: null,
            });
          }
          return editItem(turn, itemId, (item) => (item.type === "agentMessage" ? { ...item, text: item.text + delta } : item));
        }),
      );
    }
    case "item/plan/delta": {
      const { threadId, turnId, itemId, delta } = notification.params;
      return withThread(state, threadId, (view) =>
        withTurn(view, turnId, (turn) =>
          editItem(turn, itemId, (item) => (item.type === "plan" ? { ...item, text: item.text + delta } : item)),
        ),
      );
    }
    case "item/commandExecution/outputDelta": {
      const { threadId, turnId, itemId, delta } = notification.params;
      return withThread(state, threadId, (view) =>
        withTurn(view, turnId, (turn) =>
          editItem(turn, itemId, (item) =>
            item.type === "commandExecution" ? { ...item, aggregatedOutput: (item.aggregatedOutput ?? "") + delta } : item,
          ),
        ),
      );
    }
    case "item/reasoning/textDelta": {
      const { threadId, turnId, itemId, delta, contentIndex } = notification.params;
      return withThread(state, threadId, (view) =>
        withTurn(view, turnId, (turn) =>
          editItem(turn, itemId, (item) =>
            item.type === "reasoning" ? { ...item, content: appendAt(item.content, contentIndex, delta) } : item,
          ),
        ),
      );
    }
    case "item/reasoning/summaryTextDelta": {
      const { threadId, turnId, itemId, delta, summaryIndex } = notification.params;
      return withThread(state, threadId, (view) =>
        withTurn(view, turnId, (turn) =>
          editItem(turn, itemId, (item) =>
            item.type === "reasoning" ? { ...item, summary: appendAt(item.summary, summaryIndex, delta) } : item,
          ),
        ),
      );
    }
    case "turn/diff/updated": {
      const { threadId, turnId, diff } = notification.params;
      return withThread(state, threadId, (view) => withTurn(view, turnId, (turn) => ({ ...turn, diff })));
    }
    case "turn/plan/updated": {
      const { threadId, turnId, explanation, plan } = notification.params;
      return withThread(state, threadId, (view) => withTurn(view, turnId, (turn) => ({ ...turn, checklist: { explanation: explanation?.trim() || null, steps: plan } })));
    }
    case "item/mcpToolCall/progress": {
      const { threadId, turnId, itemId, message } = notification.params;
      return withThread(state, threadId, (view) => withTurn(view, turnId, (turn) => {
        const kept = [...(turn.progress?.[itemId] ?? []), message].slice(-50);
        return { ...turn, progress: { ...turn.progress, [itemId]: kept } };
      }));
    }
    case "thread/goal/updated": {
      const { threadId, goal } = notification.params;
      return { ...state, goals: { ...state.goals, [threadId]: goal } };
    }
    case "thread/goal/cleared":
      return { ...state, goals: { ...state.goals, [notification.params.threadId]: null } };
    case "thread/tokenUsage/updated": {
      const { threadId, tokenUsage } = notification.params;
      return withThread(state, threadId, (view) => ({ ...view, usage: tokenUsage }));
    }
    case "serverRequest/resolved": {
      const { requestId } = notification.params;
      return { ...state, requests: state.requests.filter((request) => !sameId(request.id, requestId)) };
    }
    case "error":
      return onError(state, notification.params);
    case "warning": {
      if (notification.params.threadId && isNodeQuiet(notification.params.message)) {
        // Not through `withTurn`: it is no news of the turn, and the place in the queue stays.
        const { threadId, message: quiet } = notification.params;
        return withThread(state, threadId, (known) => ({ ...known, turns: known.turns.map((turn) => (turn.id === known.activeTurnId ? { ...turn, quiet } : turn)) }));
      }
      // It names no turn: it is sent as the running one is ended, and may arrive after that end.
      const { threadId, message } = notification.params;
      if (threadId && threadId === state.selected && message.startsWith("Could not read attached image ")) {
        return reduce(state, { type: "notice", message });
      }
      const view = threadId ? state.threads[threadId] : undefined;
      const turnId = view?.activeTurnId ?? view?.turns.at(-1)?.id;
      if (!threadId || !turnId || !message.startsWith(NODE_SILENT)) return state;
      return withThread({ ...state, stops: { ...state.stops, [turnId]: message } }, threadId, (known) => withTurn(known, turnId, (turn) => ({ ...turn, stopped: message })));
    }
    case "hook/started": {
      const { threadId, turnId, run } = notification.params;
      if (!isAdvisorHook(run.statusMessage)) return state;
      const started = withThread(state, threadId, (view) => view.activeTurnId !== null && view.activeTurnId === turnId
        ? withTurn(view, turnId, (turn) => ({ ...turn, advisorEnded: turn.advisorEnded?.filter((id) => id !== run.id) })) : view);
      return { ...started, advisorRuns: { ...started.advisorRuns, [run.id]: threadId } };
    }
    case "hook/completed": {
      const { threadId, turnId, run } = notification.params;
      const answer = run.entries.find((entry) => (entry.kind === "context" || entry.kind === "feedback") && entry.text.startsWith(ADVISOR_FINDING));
      if (turnId && (answer || isAdvisorHook(run.statusMessage))) {
        state = withThread(state, threadId, (view) => view.activeTurnId === turnId ? withTurn(view, turnId, (turn) => {
          // Only this run's own preview goes; an answer an earlier run of the hook gave stays.
          const advisor = turn.advisor?.filter((entry) => entry.id !== run.id || entry.complete) ?? [];
          const text = answer?.text.slice(ADVISOR_FINDING.length).trim();
          const repeated = advisor.some((entry) => entry.id === run.id && entry.startedAt === run.startedAt && entry.text === text);
          if (text && !turn.advisorInterrupted && !repeated) advisor.push({ id: run.id, startedAt: run.startedAt, text, complete: true });
          return { ...turn, advisor, advisorEnded: [...(turn.advisorEnded ?? []).filter((id) => id !== run.id), run.id] };
        }) : view);
      }
      // A hook's warning or error is said to the user (a snapshot hook that could not keep the
      // folder's Undo is the case that matters: a change then has no way back). Stop, feedback and
      // context entries are for the model, not the window.
      const { [notification.params.run.id]: _ended, ...advisorRuns } = state.advisorRuns;
      state = _ended === undefined ? state : { ...state, advisorRuns };
      const said = notification.params.run.entries.filter((entry) => (entry.kind === "warning" || entry.kind === "error") && entry.text.trim() !== "");
      if (said.length === 0) return state;
      const fresh = said.map((entry) => entry.text.trim());
      return { ...state, notices: [...state.notices.filter((message) => !fresh.includes(message)), ...fresh].slice(-5) };
    }
    case "thread/archived":
      return removeThread(state, notification.params.threadId);
    case "thread/deleted":
      return removeThread(state, notification.params.threadId);
    case "thread/closed": {
      const { threadId } = notification.params;
      return withThread(state, threadId, (view) => ({ ...view, activeTurnId: null }));
    }
    default:
      return state;
  }
}

/** The thread a server request belongs to, when its parameters say. */
function requestThread(request: ServerRequest): string | null {
  const params = request.params as { threadId?: unknown; conversationId?: unknown };
  if (typeof params.threadId === "string") return params.threadId;
  if (typeof params.conversationId === "string") return params.conversationId;
  return null;
}

/** Forgets an archived thread: it leaves the lists, and the view if it was open. */
function removeThread(state: WorkState, threadId: string): WorkState {
  if (!state.threads[threadId]) return state;
  const threads = { ...state.threads };
  delete threads[threadId];
  return { ...state, threads, selected: state.selected === threadId ? null : state.selected };
}

/**
 * A thread as the server answers `thread/resume`, its times those of its last activity: resuming
 * touches the thread, and its answer says it was updated now, so opening a thread showed "now" in
 * the sidebar. The latest turn's time stands when there is one, else the time the window had.
 */
export function withLastActivity(resumed: Thread, known: Thread | null): Thread {
  const turnTimes = resumed.turns.map((turn) => turn.completedAt ?? turn.startedAt ?? 0).filter((time) => time > 0);
  const last = turnTimes.length ? Math.max(...turnTimes) : known ? known.updatedAt : resumed.updatedAt;
  if (last >= resumed.updatedAt) return resumed;
  return { ...resumed, updatedAt: last, recencyAt: known?.recencyAt ?? (resumed.recencyAt !== null ? Math.min(resumed.recencyAt, last) : null) };
}

/**
 * The place in the queue that an `error` with `willRetry` tells, or null when it tells something
 * else. Ragon marks it "serverOverloaded", which Codex's own retries never are
 * (ragon-rs/tools/src/queue.rs), so it is known without reading the text.
 */
function queueLine({ error, willRetry, turnId }: ErrorNotification): string | null {
  return willRetry && turnId !== "" && error.codexErrorInfo === "serverOverloaded" ? error.message : null;
}

/**
 * An `error` notification. A retry is a status, not a failure: no turn keeps it, and a thread that
 * stands on systemError keeps it as its line (Codex's own stream retries on a running thread show
 * nothing). A failure goes to its turn; one that names no turn (turnId "")
 * never makes an empty running turn: it is the thread's line while the thread stands on an error,
 * else a notice.
 */
function onError(state: WorkState, params: ErrorNotification): WorkState {
  const { threadId, turnId, error, willRetry } = params;
  const view = state.threads[threadId];
  if (!view) return state;
  // A 404 for a model the server does not serve is one plain sentence here too (composer.ts).
  const said = turnErrorText(error.message);
  const line = { message: said, retrying: willRetry };
  if (willRetry && view.thread.status.type === "systemError") return withThread(state, threadId, (known) => ({ ...known, pause: line }));
  if (willRetry) {
    const waiting = queueLine(params);
    const before = view.turns.find((turn) => turn.id === turnId);
    const shown = before?.waiting ?? null;
    return waiting === shown ? state : withThread(state, threadId, (known) => withTurn(known, turnId, (turn) => ({ ...turn, waiting, quiet: before?.quiet })));
  }
  if (turnId !== "") {
    // On a thread that stands on systemError nothing more will come for the turn (no turn/completed
    // follows a failed reopen): it is settled as failed and the thread no longer runs it.
    const dead = view.thread.status.type === "systemError";
    return withThread(state, threadId, (known) => {
      const marked = withTurn(known, turnId, (turn) => ({ ...turn, error, status: dead && turn.status === "inProgress" ? "failed" as const : turn.status }));
      return { ...marked, pause: null, activeTurnId: dead && known.activeTurnId === turnId ? null : marked.activeTurnId };
    });
  }
  if (view.thread.status.type === "systemError") return withThread(state, threadId, (known) => ({ ...known, pause: line }));
  const notices = [...state.notices.filter((message) => message !== said), said].slice(-5);
  return { ...withThread(state, threadId, (known) => ({ ...known, pause: null })), notices };
}

/** The line a thread shows while it stands on systemError (a paused session, or a failure with no turn); none otherwise. */
export function pauseLine(view: ThreadView | undefined): ThreadPause | null {
  return view?.thread.status.type === "systemError" ? view.pause ?? null : null;
}

/**
 * The mark of a row in the thread list: "paused" while a session waits for its node (a retrying
 * line is held), "stopped" for any other thread the server says stands on systemError (Codex sets it
 * after an ordinary failure too, and a window that came after the pause holds no line), "running"
 * while a turn runs. From the status, never from text.
 */
export function rowMark(view: ThreadView | undefined, listed: Thread): "paused" | "stopped" | "running" | null {
  const status = view?.thread.status ?? listed.status;
  if (status.type === "systemError") return pauseLine(view)?.retrying ? "paused" : "stopped";
  return view?.activeTurnId ? "running" : null;
}

/**
 * A thread as the server answered it, laid over what this window holds of it (`mergedTurns`). Read
 * again after a pause, the turn that was running when the thread came back
 * (`lostTurnId`) and that the answer does not list was lost with its node: it is shown interrupted,
 * not running for ever. A turn that started since (held input delivered on return) runs on.
 */
function laidOver(state: WorkState, answered: Thread): WorkState {
  const known = state.threads[answered.id];
  const thread = withLastActivity(answered, known?.thread ?? null);
  const fresh = emptyView(thread);
  const merged = (known ? mergedTurns(fresh.turns, known.turns) : fresh.turns)
    .map((turn) => (state.stops[turn.id] ? { ...turn, stopped: state.stops[turn.id] } : turn));
  const listed = new Set(fresh.turns.map((turn) => turn.id));
  const lost = known?.lostTurnId;
  const turns = lost ? merged.map((turn) => (turn.id === lost && !listed.has(turn.id) && turn.status === "inProgress" ? { ...turn, status: "interrupted" as const } : turn)) : merged;
  const view = { ...fresh, turns, activeTurnId: activeTurn(turns), usage: known?.usage ?? null, pause: known?.pause ?? null };
  return { ...state, threads: { ...state.threads, [thread.id]: view } };
}

/** What may be told to the window's state at any time: all but "opened" and "select", which change the chat in front and have to ask first whether they still may. */
export type Update = Exclude<Action, { type: "opened" | "select" }>;

export function reduce(state: WorkState, action: Action): WorkState {
  switch (action.type) {
    case "server":
      return {
        ...state,
        server: action.status,
        // A new server speaks for itself: what the last one waited for is over.
        stderr: action.status === "starting" ? [] : state.stderr,
        requests: action.status === "exited" ? [] : state.requests,
        // No turn outlives its server here: each one is read again from the next server.
        threads: action.status === "exited"
          ? Object.fromEntries(Object.entries(state.threads).map(([id, view]) => [id, view.activeTurnId ? lostView(view) : view]))
          : state.threads,
        // Start again worked: the notices of the exit are no longer true (they stayed until a restart).
        notices: action.status === "ready" && state.notices.some((message) => message.startsWith(SERVER_EXITED))
          ? state.notices.filter((message) => !message.startsWith(SERVER_EXITED))
          : state.notices,
      };
    case "stderr":
      return { ...state, stderr: [...state.stderr, action.line].slice(-STDERR_KEPT) };
    case "protocolError":
      return { ...state, protocolErrors: [...state.protocolErrors, action.line].slice(-STDERR_KEPT) };
    case "threads": {
      const threads = { ...state.threads };
      for (const thread of action.list) {
        // A listed thread keeps what this window already streamed into it.
        // So do its title and first question, when the listing has none yet.
        const known = threads[thread.id]?.thread;
        threads[thread.id] = known
          ? { ...threads[thread.id], thread: { ...thread, turns: known.turns, preview: withoutContext(thread.preview || known.preview), name: thread.name ?? known.name } }
          : emptyView(thread);
      }
      return { ...state, threads };
    }
    case "opened":
      // An answer without a thread changes nothing: thrown here, in the render, it would empty the
      // whole window (the e2e stand-in once answered thread/resume so, and the composer vanished).
      if (!action.thread?.id) return state;
      return { ...laidOver(state, action.thread), selected: action.thread.id };
    case "loaded":
      return action.thread?.id ? laidOver(state, action.thread) : state;
    case "reread":
      return action.thread?.id && state.threads[action.thread.id] ? laidOver(state, action.thread) : state;
    case "select":
      return { ...state, selected: action.threadId };
    case "notification":
      return onNotification(state, action.notification);
    case "advisorProgress": {
      const { threadId, turnId, runId, text } = action.progress;
      if (!text.trim()) return state;
      return withThread(state, threadId, (view) => view.activeTurnId === turnId ? withTurn(view, turnId, (turn) => {
        if (turn.advisorInterrupted || turn.advisorEnded?.includes(runId)) return turn;
        const advisor = turn.advisor?.filter((entry) => entry.id !== runId || entry.complete) ?? [];
        return { ...turn, advisor: [...advisor, { id: runId, text, complete: false }] };
      }) : view);
    }
    case "advisorInterrupted":
      return withThread(state, action.threadId, (view) => view.activeTurnId === action.turnId ? withTurn(view, action.turnId, (turn) => ({
        ...turn,
        advisor: action.interrupted ? turn.advisor?.filter((entry) => entry.complete) : turn.advisor,
        advisorInterrupted: action.interrupted,
      })) : view);
    case "serverRequest":
      return {
        ...state,
        requests: [
          ...state.requests.filter((request) => !sameId(request.id, action.request.id)),
          { id: action.request.id, method: action.request.method, params: action.request.params, threadId: requestThread(action.request) },
        ],
      };
    case "answered":
      return { ...state, requests: state.requests.filter((request) => !sameId(request.id, action.id)) };
    case "archived":
      return removeThread(state, action.threadId);
    case "notice":
      // The same notice again moves to the end rather than stacking up.
      return { ...state, notices: [...state.notices.filter((message) => message !== action.message), action.message].slice(-5) };
    case "dropNotice":
      return state.notices.includes(action.message) ? { ...state, notices: state.notices.filter((message) => message !== action.message) } : state;
    case "dismissNotice":
      return { ...state, notices: state.notices.filter((_, index) => index !== action.index) };
    case "queue":
      return { ...state, queues: { ...state.queues, [action.threadId]: action.items } };
    case "goal":
      return { ...state, goals: { ...state.goals, [action.threadId]: action.goal } };
  }
}

/**
 * The sidebar: threads grouped by project folder, most recently updated first (§6.1). Ask threads
 * have a list of their own (ask.ts), not one "project" per scratch folder.
 */
export function projects(state: WorkState, askRoot: string | null = null, folderOf: (thread: Thread) => string = (thread) => thread.cwd): { cwd: string; threads: Thread[] }[] {
  return projectFolders(threadMetadata(state.threads), askRoot, folderOf);
}

export function projectFolders(threads: Thread[], askRoot: string | null, folderOf: (thread: Thread) => string): { cwd: string; threads: Thread[] }[] {
  const byCwd = new Map<string, Thread[]>();
  for (const thread of threads) {
    if (thread.ephemeral || thread.parentThreadId || isAskThread(thread, askRoot)) continue;
    // A thread in a managed worktree is listed under the project it was started for (DESKTOP_PARITY §2.6).
    const folder = folderOf(thread);
    const list = byCwd.get(folder) ?? [];
    list.push(thread);
    byCwd.set(folder, list);
  }
  const recency = (thread: Thread) => thread.recencyAt ?? thread.updatedAt;
  // Threads newest first inside a group; the groups themselves in a stable order, by when each folder
  // was first used (its oldest thread), so a group never jumps up the sidebar because one of its threads
  // became active (the vendor's fix in its 26.814; DESKTOP_PARITY §4.5 item 13). The user's own order
  // (dragged in the sidebar, `prefs.projectOrder`) is laid over it by `ordered` (projects.ts).
  const first = (threads: Thread[]) => Math.min(...threads.map((thread) => thread.createdAt));
  return [...byCwd.entries()]
    .map(([cwd, threads]) => ({ cwd, threads: threads.sort((a, b) => recency(b) - recency(a)) }))
    .sort((a, b) => first(a.threads) - first(b.threads) || a.cwd.localeCompare(b.cwd));
}

/** Why a permission cannot be chosen, by the sentence `permissionChoices` gives. */
export const NOT_ALLOWED_HERE = "not allowed by this machine's requirements";

export interface PermissionChoice {
  id: string;
  label: string;
  /** One line of our own under the name. */
  detail: string;
  disabled: boolean;
  reason: string | null;
  /** Drawn in the warning colour. */
  warning?: boolean;
}

export const FULL_ACCESS_AT_ON =
  "airgapped is on, and Full Access runs commands with no sandbox, which is what takes their network away";

/** The picker's rows, in Codex's order and under Codex's names (APP_UI_MATCH R5): the profile each one runs under, or null. */
const PERMISSION_ROWS: { id: string | null; label: string; detail: string; warning?: boolean }[] = [
  { id: ":workspace", label: "Ask for approval", detail: "Edits in the project folder run; anything else asks." },
  { id: null, label: "Approve for me", detail: "A reviewer on this machine answers what it can." },
  { id: ":danger-full-access", label: "Full access", detail: "Commands run with no sandbox and no questions.", warning: true },
  { id: ":read-only", label: "Read only", detail: "Reads files and answers; changes nothing." },
];

/**
 * The permission picker's rows (§8.2): Codex's three names in its order, then our own Read only as a
 * fourth choice (owner answer 6: it is kept, never dropped). At `/airgapped on` Full access is shown disabled with the
 * reason. "Approve for me" is a row only where the desktop host has a local reviewer.
 */
export function permissionChoices(profiles: PermissionProfileSummary[], airgappedOn: boolean, approveForMe = false): PermissionChoice[] {
  return PERMISSION_ROWS.filter((row) => row.id !== null || approveForMe).map((row) => {
    const profile = profiles.find((entry) => entry.id === (row.id ?? ":workspace"));
    const reason = profile && !profile.allowed
      ? NOT_ALLOWED_HERE
      : airgappedOn && row.id === ":danger-full-access"
        ? FULL_ACCESS_AT_ON
        : null;
    return { id: row.id ?? ":approve-for-me", label: row.label, detail: row.detail, disabled: reason !== null, reason, ...(row.warning ? { warning: true } : {}) };
  });
}

/** The context indicator: how full the window is, from the last request's usage (§6.2). */
export function contextUse(usage: ThreadTokenUsage | null): { used: number; window: number; percent: number } | null {
  if (!usage || !usage.modelContextWindow) return null;
  const used = usage.last.totalTokens;
  return { used, window: usage.modelContextWindow, percent: Math.min(100, Math.round((used / usage.modelContextWindow) * 100)) };
}

/** A thread's subagents (threads it started), newest first. */
export function subagents(state: WorkState, parentId: string): Thread[] {
  return Object.values(state.threads).map((view) => view.thread).filter((thread) => thread.parentThreadId === parentId)
    .sort((a, b) => b.createdAt - a.createdAt);
}

/** Whether a thread is working now: a turn running, or the server says it is active. */
export function isWorking(state: WorkState, threadId: string): boolean {
  const view = state.threads[threadId];
  return Boolean(view?.activeTurnId) || view?.thread.status.type === "active";
}

/** How many threads are working at once: they all share the one model server (DESKTOP_PARITY §2.13). */
export function workingCount(state: WorkState): number {
  return Object.keys(state.threads).filter((id) => isWorking(state, id)).length;
}
