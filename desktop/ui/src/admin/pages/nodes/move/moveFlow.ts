import type { NodeInfo, Request, Result, StepUpRequired } from "../../../transport";
import { moveText as t } from "./text";

/** What the wizard needs: the primary's action call and the job's end. Mocked in tests. */
export interface MoveTransport {
  call(request: Request, token?: string): Promise<Result | StepUpRequired>;
  /** The password typed again for this one request; a single-use token bound to it. */
  stepUp(request: Request, proof: string): Promise<string>;
  /** The job's state; `result` is the move's answer once it ended. */
  job(node: string, id: string): Promise<{ state: "running" | "done" | "failed" | "cancelled"; result?: MoveResult }>;
}
/** The move's answer (dreamference/node/move_primary.py `MovePrimary.run`). */
export interface MoveResult {
  ok: boolean;
  summary: string;
  primary: string;
  companySignInCarried?: boolean;
  steps: { step: string; ok: boolean; summary: string }[];
  manual: string[];
}
/**
 * The move's job as v1 answers it (an Operation). A finished move carries its own answer
 * (primary, steps, manual commands) in `result.move`; one without it ends with no answer.
 */
export function readMoveJob(raw: unknown, node: string, id: string): Awaited<ReturnType<MoveTransport["job"]>> {
  const job = raw as { id?: string; node?: string; action?: string; state?: string; result?: { summary?: string; move?: Omit<MoveResult, "summary"> } | null };
  if (!job || job.id !== id || job.node !== node || job.action !== "node.primary") throw Error();
  if (job.state === "queued" || job.state === "running" || job.state === "cancelling") return { state: "running" };
  const move = job.result?.move;
  // The summary rides on the Outcome, the rest of the answer on `move`.
  const answer = move ? { ...move, summary: job.result?.summary ?? "" } : undefined;
  if (job.state === "succeeded") return answer ? { state: "done", result: answer } : { state: "done" };
  // A refused, rolled-back or half-done move finishes as failed and still carries its answer.
  if (job.state === "failed") return answer ? { state: "failed", result: answer } : { state: "failed" };
  if (job.state !== "cancelled") throw Error();
  return { state: job.state };
}
export type MoveState =
  | { phase: "choose"; candidates: string[]; blocked: string | null }
  | { phase: "confirm"; target: string; lines: string[] }
  | { phase: "step-up"; target: string }
  /** `misses` counts the job reads in a row that got no answer, the first of them at `since`. */
  | { phase: "running"; target: string; job: string; misses?: number; since?: number }
  | { phase: "moved"; target: string; line: string }
  | { phase: "rolled-back"; line: string; steps: MoveResult["steps"] }
  | { phase: "manual"; line: string; manual: string[]; steps: MoveResult["steps"] }
  | { phase: "lost"; target: string; line: string }
  | { phase: "failed"; line: string };

/** A running job is read every few seconds; with no answer the reads back off (spec 4.6). */
export const FOLLOW_MS = 3000;
export const BACKOFF_MAX_MS = 30_000;
/** How long the page keeps trying to reach the primary before it shows the job's last known state. */
export const RECONNECT_MS = 5 * 60_000;

/** The first page: every secondary is a candidate, and one offline node blocks the move (every node must follow). */
export function choose(nodes: NodeInfo[], primary: string): MoveState {
  const others = nodes.filter(n => n.id !== primary);
  const offline = nodes.find(n => n.state !== "online");
  const blocked = others.length === 0 ? t.none : offline ? t.offline(offline.name) : null;
  return { phase: "choose", candidates: others.map(n => n.id), blocked };
}

/** The confirmation says exactly what happens, on which nodes, and that the connection drops (spec 4.6). */
export function confirm(nodes: NodeInfo[], primary: string, target: string): MoveState {
  const name = (id: string) => nodes.find(n => n.id === id)?.name ?? id;
  const from = name(primary), to = name(target);
  return { phase: "confirm", target, lines: [t.confirmTitle(from, to), t.moves(to), t.follows(to), t.stays(from), t.rollback, t.cuts(from, to)] };
}

export const moveRequest = (primary: string, target: string): Request =>
  ({ node: primary, action: "node.primary", inputs: { primaryId: target } });

/** Starts `node.primary` on the primary as a job; a danger action always asks for the password first. */
export async function start(transport: MoveTransport, primary: string, target: string, token?: string): Promise<MoveState> {
  try {
    const answer = await transport.call(moveRequest(primary, target), token);
    if ("stepUp" in answer) return { phase: "step-up", target };
    if (!answer.job) return { phase: "failed", line: t.failed };
    return { phase: "running", target, job: answer.job };
  } catch {
    return { phase: "failed", line: t.failed };
  }
}

/** The end page from the move's answer: moved, rolled back, or the manual steps for the nodes left behind. */
export function ended(result: MoveResult | undefined, primary: string, target: string, name: (id: string) => string = id => id): MoveState {
  if (!result) return { phase: "failed", line: t.failed };
  if (result.ok && result.primary === target) {
    const line = t.moved(name(target));
    return { phase: "moved", target, line: result.companySignInCarried === true ? `${line} ${t.companySignInCarried}` : line };
  }
  // The seal's answer was lost: the target is the primary and nothing was rolled back.
  if (result.primary === target) return { phase: "manual", line: t.unsealed(name(target)), manual: result.manual, steps: result.steps };
  if (result.manual.length > 0) return { phase: "manual", line: t.notRolledBack, manual: result.manual, steps: result.steps };
  return { phase: "rolled-back", line: t.rolledBack(name(primary)), steps: result.steps };
}

type Running = Extract<MoveState, { phase: "running" }>;

/** The wait before the next read of the job: steady while it answers, doubling up to a cap while it does not. */
export function followDelay(state: Running): number {
  const misses = state.misses ?? 0;
  return misses === 0 ? FOLLOW_MS : Math.min(FOLLOW_MS * 2 ** (misses - 1), BACKOFF_MAX_MS);
}

/** Reads the job once: a running job stays on the running page; an end shows the job record's answer.
 *  With no answer the page backs off, and after five minutes without one it shows the last known state. */
export async function follow(transport: MoveTransport, primary: string, state: Running, now: number = Date.now(), name: (id: string) => string = id => id): Promise<MoveState> {
  try {
    const job = await transport.job(primary, state.job);
    if (job.state === "running") return state.misses ? { phase: "running", target: state.target, job: state.job } : state;
    if (!job.result) return { phase: "failed", line: t.jobEnded(job.state) };
    return ended(job.result, primary, state.target, name);
  } catch {
    const since = state.since ?? now;
    if (now - since >= RECONNECT_MS) return { phase: "lost", target: state.target, line: t.lost(name(primary), name(state.target)) };
    return { ...state, misses: (state.misses ?? 0) + 1, since };
  }
}

/** One line per step of the answer, with its text. */
export const stepLines = (steps: MoveResult["steps"]) =>
  steps.map(s => `${s.ok ? "✓" : "✗"} ${t.steps[s.step] ?? s.step}${s.ok ? "" : `: ${s.summary}`}`);

export function mockMove(options: { result?: MoveResult; stepUp?: boolean; reject?: boolean; down?: boolean } = {}): MoveTransport & { calls: Request[] } {
  const calls: Request[] = [];
  return {
    calls,
    call: async (request, token) => {
      calls.push(request);
      if (options.reject) throw new Error("x");
      if (options.stepUp && !token) return { stepUp: "required", risk: "danger" };
      return { summary: "started", job: "job1" };
    },
    stepUp: async () => "token",
    job: async () => {
      if (options.down) throw new Error("unreachable");
      return options.result ? { state: options.result.ok ? "done" : "failed", result: options.result } : { state: "running" };
    },
  };
}
