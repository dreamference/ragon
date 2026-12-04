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
  steps: { step: string; ok: boolean; summary: string }[];
  manual: string[];
}
export type MoveState =
  | { phase: "choose"; candidates: string[]; blocked: string | null }
  | { phase: "confirm"; target: string; lines: string[] }
  | { phase: "step-up"; target: string }
  | { phase: "running"; target: string; job: string }
  | { phase: "moved"; target: string; line: string }
  | { phase: "rolled-back"; line: string; steps: MoveResult["steps"] }
  | { phase: "manual"; line: string; manual: string[]; steps: MoveResult["steps"] }
  | { phase: "failed"; line: string };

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
export function ended(result: MoveResult | undefined, primary: string, target: string): MoveState {
  if (!result) return { phase: "failed", line: t.failed };
  if (result.ok && result.primary === target) return { phase: "moved", target, line: t.moved(target) };
  if (result.manual.length > 0) return { phase: "manual", line: t.notRolledBack, manual: result.manual, steps: result.steps };
  return { phase: "rolled-back", line: t.rolledBack(primary), steps: result.steps };
}

/** Reads the job once; a running job stays on the running page. */
export async function follow(transport: MoveTransport, primary: string, state: Extract<MoveState, { phase: "running" }>): Promise<MoveState> {
  try {
    const job = await transport.job(primary, state.job);
    if (job.state === "running") return state;
    return ended(job.result, primary, state.target);
  } catch {
    return state;
  }
}

/** One line per step of the answer, with its text. */
export const stepLines = (steps: MoveResult["steps"]) =>
  steps.map(s => `${s.ok ? "✓" : "✗"} ${t.steps[s.step] ?? s.step}${s.ok ? "" : `: ${s.summary}`}`);

export function mockMove(options: { result?: MoveResult; stepUp?: boolean; reject?: boolean } = {}): MoveTransport & { calls: Request[] } {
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
    job: async () => (options.result ? { state: options.result.ok ? "done" : "failed", result: options.result } : { state: "running" }),
  };
}
