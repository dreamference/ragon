import type { Inputs, Job, Request, Result, StepUpRequired } from "../../transport";
import { powerText } from "./text";

export type PowerKind = "reboot" | "shutdown";
/** What the page needs: the job list (A4), the services picker and the primary's action call. Mocked in tests. */
export interface PowerTransport {
  jobs(node: string): Promise<Job[]>;
  services(node: string): Promise<string[]>;
  call(request: Request): Promise<Result | StepUpRequired>;
}
export type PowerState =
  | { phase: "refused"; running: string[]; line: string }
  | { phase: "sent"; line: string }
  | { phase: "step-up"; risk: "risky" | "danger" }
  | { phase: "failed"; line: string };

/**
 * Whether the web server runs these actions at all. It hands a node's runner only the root actions `allows_runtime_root`
 * names (ragon-rs/web/src/admin/runtime.rs) and answers 503 to the two here, so a button could never work: the page
 * shows the command to type on the node instead. Turned on together with that list (power.test.ts compares the two).
 */
export const SERVER_RUNS_POWER = false;
export const POWER_ACTIONS: ReadonlySet<string> = new Set(["node.reboot", "node.shutdown"]);
/** What a person types on the node instead (Linux and macOS). */
export const POWER_COMMANDS: Readonly<Record<PowerKind, string>> = { reboot: "sudo shutdown -r now", shutdown: "sudo shutdown -h now" };

const actionOf = (kind: PowerKind) => (kind === "reboot" ? "node.reboot" : "node.shutdown");

export async function powerRefusal(jobs: PowerTransport["jobs"], node: string, force: boolean): Promise<PowerState | null> {
  let running: string[];
  try {
    running = (await jobs(node)).filter(job => job.state === "running").map(job => job.id);
  } catch {
    // An unreadable job list is not "no jobs": refuse unless forced.
    running = force ? [] : ["unknown"];
  }
  if (running.length && !force) return { phase: "refused", running, line: powerText.refused(running.length, node) };
  return null;
}

/**
 * Reboot or shut down. Refused here while a job runs unless forced (stricter than the helper, which is the second guard);
 * `force` is always sent as given, never implied, so the primary's ticket names `--force` only when the admin ticked it.
 */
export async function requestPower(t: PowerTransport, node: string, kind: PowerKind, force = false): Promise<PowerState> {
  const blocked = await powerRefusal(t.jobs, node, force);
  if (blocked) return blocked;
  const inputs: Inputs = { name: node, force };
  try {
    const answer = await t.call({ node, action: actionOf(kind), inputs });
    if ("stepUp" in answer) return { phase: "step-up", risk: answer.risk };
    return { phase: "sent", line: powerText.done(kind === "reboot" ? powerText.reboot : powerText.shutdown, node) };
  } catch {
    return { phase: "failed", line: powerText.failed };
  }
}

/** Restart the model server or a Ragon service (RQ-30.1): the service must come from the node's own list. */
export async function restartService(t: PowerTransport, node: string, service: string): Promise<PowerState> {
  const known = await t.services(node).catch(() => [] as string[]);
  if (!known.includes(service)) return { phase: "failed", line: powerText.failed };
  try {
    const answer = await t.call({ node, action: "services.restart", inputs: { node, service } });
    if ("stepUp" in answer) return { phase: "step-up", risk: answer.risk };
    return { phase: "sent", line: powerText.restartDone(service, node) };
  } catch {
    return { phase: "failed", line: powerText.failed };
  }
}

export function mockPower(options: { jobs?: Job[]; services?: string[]; reject?: boolean } = {}): PowerTransport & { calls: Request[] } {
  const calls: Request[] = [];
  return {
    calls,
    jobs: async () => options.jobs ?? [],
    services: async () => options.services ?? ["model-server", "web"],
    call: async request => {
      calls.push(request);
      if (options.reject) throw new Error("x");
      return { summary: "ok" };
    },
  };
}
