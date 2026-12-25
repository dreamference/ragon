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

/** Reduce the failed attempt, no lower than the node's platform serves. An unknown cap has no safe retry. */
export function smallerContext(current: unknown, minimum: unknown): number | undefined {
  if (!isContext(current) || !isContext(minimum) || current <= minimum) return undefined;
  return Math.max(minimum, Math.floor(current / 2));
}

function isContext(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= minContext && value <= maxContextLimit;
}

/** What the node says a retry must repeat. Anything else, or nothing, is an attempt no retry can stand for. */
function retrySettings(value: unknown): Inputs | undefined {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return undefined;
  const valid = Object.entries(value).every(([name, set]) =>
    name === "engine" ? set === "ragon" || set === "sglang"
      : name === "maxContext" ? isContext(set)
        : (name === "noDraft" || name === "noGate") && set === true);
  return valid ? value as Inputs : undefined;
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

/** The failed attempt as `server.logs` describes it. */
export interface FailedStart {
  failedPort?: unknown;
  failedContext?: unknown;
  failedSettings?: unknown;
  minContext?: unknown;
}

/** Memory short: a smaller context, or no drafter. Port busy: another port. GPU taken: no drafter.
 * Every retry repeats the failed attempt's settings, and all but the port one its port; without
 * either there is none. `accepts` is what the connected primary's catalogue lists: it refuses a whole start
 * for one input it does not know, before the node sees it, so such a retry is not offered. */
export function remedies(failure: StartFailure | undefined, attempt: FailedStart, accepts: readonly string[] = []): Remedy[] {
  return remediesFor(failure, attempt).filter(({ inputs }) => Object.keys(inputs).every(name => accepts.includes(name)));
}

function remediesFor(failure: StartFailure | undefined, attempt: FailedStart): Remedy[] {
  const attempted = validPort(attempt.failedPort);
  const settings = retrySettings(attempt.failedSettings);
  if (attempted === undefined || settings === undefined) return [];
  const same: Inputs = { ...settings, port: attempted };
  const withGateNotice = (describe: (node: string) => string) => (node: string) => {
    const effect = describe(node);
    return settings.noGate === true ? `${effect} ${en.startRetryNoGate}` : effect;
  };
  const effectOf = (label: string, standard: (node: string) => string) =>
    withGateNotice(Object.keys(settings).length ? node => en.page(label, node) : standard);
  // An attempt that already left the drafter out has nothing left to leave out.
  const noDrafter: Remedy[] = settings.noDraft === true ? [] : [{ key: "no-drafter", label: en.startWithoutDrafter,
    effect: effectOf(en.startWithoutDrafter, en.startWithoutDrafterEffect), inputs: { ...same, noDraft: true } }];
  if (failure === "memory") {
    const maxContext = smallerContext(attempt.failedContext, attempt.minContext);
    if (maxContext === undefined) return noDrafter;
    const label = en.startSmallerContext(maxContext);
    return [{ key: "smaller-context", label,
      effect: effectOf(label, node => en.startSmallerContextEffect(node, maxContext)), inputs: { ...same, maxContext } }, ...noDrafter];
  }
  if (failure === "gpu") return noDrafter;
  if (failure === "port") {
    const port = otherPort(attempted);
    if (port === undefined) return [];
    return [{ key: "other-port", label: en.startOtherPort(port),
      effect: withGateNotice(node => en.startOtherPortEffect(node, port)), inputs: { ...settings, port } }];
  }
  return [];
}
