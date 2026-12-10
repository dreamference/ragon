/**
 * The session start of the extension (spec IE-5): the installed `ragon`'s version is judged once
 * before the panel loads, so a warning is shown and the work continues, and a refusal means nothing
 * is started and no request is made. A version that cannot be read or asked for refuses.
 */

import { checkCompat, type Compat, type ProtocolRange, PROTOCOL } from "./compat";

export interface SessionHost {
  /** The text of `ragon --version`; may reject. */
  readVersion(): Promise<string | null>;
  showWarning(message: string): void;
  showError(message: string): void;
  range?: ProtocolRange;
}

export const UNREADABLE_FAILURE = "Ragon could not run `ragon --version`, so the extension will not start; install ragon and the extension of the same release.";

/** Judges once; the result is kept for the life of the activation and shown to the user once. */
export function createSessionGate(host: SessionHost): () => Promise<boolean> {
  let decision: Promise<boolean> | null = null;
  const decide = async (): Promise<boolean> => {
    let result: Compat;
    try {
      result = checkCompat(await host.readVersion(), host.range ?? PROTOCOL);
    } catch {
      result = { level: "refuse", message: UNREADABLE_FAILURE };
    }
    if (result.level === "refuse") host.showError(result.message);
    else if (result.level === "warn") host.showWarning(result.message);
    return result.level !== "refuse";
  };
  return () => (decision ??= decide());
}
