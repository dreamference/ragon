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

const fallbackContext = 16_384;
const minContext = 256;

/** `server.logs` names the cause and nothing else; anything but the three names is no cause. */
export function startFailureOf(logs: unknown): StartFailure | undefined {
  const cause = logs !== null && typeof logs === "object" ? (logs as Record<string, unknown>).failure : undefined;
  return cause === "memory" || cause === "port" || cause === "gpu" ? cause : undefined;
}

/** Half the running context when the status names it, else a fixed 16 384; never below 256. */
export function smallerContext(status: Record<string, unknown> | undefined): number {
  const current = status?.max_context;
  return typeof current === "number" && Number.isInteger(current) && current >= 2 * minContext
    ? Math.floor(current / 2) : fallbackContext;
}

/** The next port above the configured one, or the one below at the top of the range; none without a configured port. */
export function otherPort(port: unknown): number | undefined {
  if (typeof port !== "number" || !Number.isInteger(port) || port < 1024 || port > 65535) return undefined;
  const next = port < 65535 ? port + 1 : port - 1;
  return next >= 1024 ? next : undefined;
}

/** Memory short: a smaller context, or no drafter. Port busy: the other port. GPU taken: no drafter. */
export function remedies(failure: StartFailure | undefined, status: Record<string, unknown> | undefined): Remedy[] {
  const noDrafter: Remedy = { key: "no-drafter", label: en.startWithoutDrafter,
    effect: en.startWithoutDrafterEffect, inputs: { noDraft: true } };
  if (failure === "memory") {
    const maxContext = smallerContext(status);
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
