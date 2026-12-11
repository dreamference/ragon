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

/** The next port above the configured one, or the one below at the top of the range; none without a configured port. */
export function otherPort(port: unknown): number | undefined {
  if (typeof port !== "number" || !Number.isInteger(port) || port < 1024 || port > 65535) return undefined;
  const next = port < 65535 ? port + 1 : port - 1;
  return next >= 1024 ? next : undefined;
}

/** Memory short: a smaller context, or no drafter. Port busy: the other port. GPU taken: no drafter. */
export function remedies(failure: StartFailure | undefined, status: Record<string, unknown> | undefined, failedContext?: unknown): Remedy[] {
  const noDrafter: Remedy = { key: "no-drafter", label: en.startWithoutDrafter,
    effect: en.startWithoutDrafterEffect, inputs: { noDraft: true } };
  if (failure === "memory") {
    const maxContext = smallerContext(failedContext);
    if (maxContext === undefined) return [noDrafter];
    return [{ key: "smaller-context", label: en.startSmallerContext(maxContext),
      effect: node => en.startSmallerContextEffect(node, maxContext), inputs: { maxContext } }, noDrafter];
  }
  if (failure === "gpu") return [noDrafter];
  if (failure === "port") {
    const port = otherPort(status?.port);
    return port === undefined ? [] : [{ key: "other-port", label: en.startOtherPort(port),
      effect: node => en.startOtherPortEffect(node, port), inputs: { port } }];
  }
  return [];
}
