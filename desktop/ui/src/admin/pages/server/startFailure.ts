import { en } from "../../english";
import type { Inputs } from "../../transport";

export type StartFailure = "memory" | "port" | "gpu";

/** One-click retry of `server.start`: the typed inputs it adds, and the words for its button and dialog. */
export interface Remedy {
  key: "smaller-context" | "no-drafter" | "other-port";
  label: string;
  effect: (node: string) => string;
  inputs: Inputs;
}

const maxContextLimit = 4_194_304;
const minContext = 256;

/** `server.logs` names the cause and nothing else; anything but the three names is no cause. */
export function startFailureOf(logs: unknown): StartFailure | undefined {
  const cause = logs !== null && typeof logs === "object" ? (logs as Record<string, unknown>).failure : undefined;
  return cause === "memory" || cause === "port" || cause === "gpu" ? cause : undefined;
}

/** Reduce the failed attempt within the catalogue range. An unknown cap has no safe retry. */
export function smallerContext(current: unknown): number | undefined {
  if (typeof current !== "number" || !Number.isSafeInteger(current) || current <= minContext || current > maxContextLimit) return undefined;
  return Math.max(minContext, Math.floor(current / 2));
}

/** The next port above the failed one, or the one below at the top of the range; none without a failed port. */
export function otherPort(value: unknown): number | undefined {
  const port = validPort(value);
  if (port === undefined) return undefined;
  const next = port < 65535 ? port + 1 : port - 1;
  return next >= 1024 ? next : undefined;
}

function validPort(port: unknown): number | undefined {
  return typeof port === "number" && Number.isInteger(port) && port >= 1024 && port <= 65535 ? port : undefined;
}

/** Memory short: a smaller context, or no drafter. Port busy: another port. GPU taken: no drafter.
 * Every retry but the port one stays on the failed attempt's port; without that port there is none. */
export function remedies(failure: StartFailure | undefined, failedPort: unknown, failedContext?: unknown): Remedy[] {
  const attempted = validPort(failedPort);
  if (attempted === undefined) return [];
  const same: Inputs = { port: attempted };
  const noDrafter: Remedy = { key: "no-drafter", label: en.startWithoutDrafter,
    effect: en.startWithoutDrafterEffect, inputs: { noDraft: true, ...same } };
  if (failure === "memory") {
    const maxContext = smallerContext(failedContext);
    if (maxContext === undefined) return [noDrafter];
    return [{ key: "smaller-context", label: en.startSmallerContext(maxContext),
      effect: node => en.startSmallerContextEffect(node, maxContext), inputs: { maxContext, ...same } }, noDrafter];
  }
  if (failure === "gpu") return [noDrafter];
  if (failure === "port") {
    const port = otherPort(attempted);
    return port === undefined ? [] : [{ key: "other-port", label: en.startOtherPort(port),
      effect: node => en.startOtherPortEffect(node, port), inputs: { port } }];
  }
  return [];
}
