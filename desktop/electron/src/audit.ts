// The audit's session (`RAGON_APP_AUDIT=<seconds>`, used by the egress audit and by the macOS, Windows
// and Linux smoke launches of the packaged app) used to quit with status 0 whatever happened: a blank
// window or a server that never started passed. Now it quits 0 only when the window's page mounted and
// shook hands with the bundled ragon app-server, and 1 with the reasons on stderr otherwise. No Electron here.

export interface AuditFacts {
  /** `ragon app-server` was started (not: failed to start). */
  serverStarted: boolean;
  /** The hidden app window still has `.composer` mounted in its live DOM when the audit ends. */
  composerMounted: boolean;
  /** The page finished the protocol handshake (`initialize`, `initialized`) with the server. */
  handshakeDone: boolean;
  /** Load failures, renderer crashes, uncaught JS errors, or unhandled promise rejections. */
  pageProblems: readonly string[];
  /** The server exited before the audit ended, with its status. */
  serverExit: number | null;
}

/** The part of Electron's `webContents.debugger` the audit's one question needs. */
export interface AuditDebugger {
  attach(protocolVersion?: string): void;
  detach(): void;
  sendCommand(method: string, commandParams?: Record<string, unknown>): Promise<unknown>;
}

/**
 * Asks Chromium whether `.composer` is in the window's live DOM at audit exit (not latched on first
 * paint), over the DevTools protocol: no script of the app's main process runs in any page. Uncaught
 * errors and unhandled rejections arrive through `console-message` (auditConsoleProblem).
 */
export async function readAuditSnapshot(devtools: AuditDebugger): Promise<{ composerMounted: boolean }> {
  devtools.attach("1.3");
  try {
    const { root } = (await devtools.sendCommand("DOM.getDocument", { depth: 0 })) as { root: { nodeId: number } };
    const { nodeId } = (await devtools.sendCommand("DOM.querySelector", { nodeId: root.nodeId, selector: ".composer" })) as { nodeId: number };
    return { composerMounted: nodeId !== 0 };
  } finally {
    devtools.detach();
  }
}

/**
 * Extracts an uncaught renderer JS error or unhandled promise rejection reported through
 * Chromium's `console-message` event (`Uncaught ...`), ignoring ordinary console output.
 */
export function auditConsoleProblem(first: unknown, ...legacy: unknown[]): string | null {
  const details = (typeof first === "object" && first !== null && "message" in first ? first : null) as {
    level?: unknown;
    message?: unknown;
  } | null;
  const levels = ["debug", "info", "warning", "error"];
  const level = details ? String(details.level ?? "info") : (levels[Number(legacy[0])] ?? "info");
  if (level !== "error") return null;
  const raw = String(details ? details.message ?? "" : legacy[1] ?? "").trim();
  if (!/^Uncaught(?:\s|:|$)/.test(raw)) return null;
  const firstLine = raw.split(/\r?\n/, 1)[0]?.trim() ?? raw;
  return `uncaught page error: ${firstLine}`;
}

/** Combines main-process `webContents` problems with the renderer's live DOM snapshot. */
export function mergeAuditSnapshot(
  recordedProblems: readonly string[],
  snapshot: unknown,
): { composerMounted: boolean; pageProblems: string[] } {
  const seen = new Set<string>();
  const pageProblems: string[] = [];
  const add = (problem: string) => {
    if (!problem || seen.has(problem)) return;
    seen.add(problem);
    pageProblems.push(problem);
  };
  for (const problem of recordedProblems) add(problem);
  if (!snapshot || typeof snapshot !== "object") {
    add("the window's composer could not be inspected");
    return { composerMounted: false, pageProblems };
  }
  const record = snapshot as { composerMounted?: unknown };
  return {
    composerMounted: record.composerMounted === true,
    pageProblems,
  };
}

/** The exit status of an audit session, and what to say about each failure. */
export function auditVerdict(facts: AuditFacts): { code: number; problems: string[] } {
  const problems: string[] = [];
  if (!facts.serverStarted) problems.push("the bundled ragon app-server did not start");
  if (facts.serverExit !== null) problems.push(`the bundled ragon app-server exited with status ${facts.serverExit}`);
  for (const problem of facts.pageProblems) problems.push(problem);
  if (!facts.composerMounted) problems.push("the window did not mount .composer");
  if (facts.pageProblems.length === 0 && !facts.handshakeDone) problems.push("the window never completed the app-server handshake: the bundled ragon app-server had not answered it when the audit ended (it answers only once its model server does)");
  return { code: problems.length === 0 ? 0 : 1, problems };
}
