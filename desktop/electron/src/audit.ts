// The audit's session (`RAGON_APP_AUDIT=<seconds>`, used by the egress audit and by the macOS, Windows
// and Linux smoke launches of the packaged app) used to quit with status 0 whatever happened: a blank
// window or a server that never started passed. Now it quits 0 only when the window's page mounted and
// shook hands with the bundled ragon app-server, and 1 with the reasons on stderr otherwise. No Electron here.

export interface AuditFacts {
  /** `ragon app-server` was started (not: failed to start). */
  serverStarted: boolean;
  /** The hidden app window rendered its composer. */
  composerMounted: boolean;
  /** The page finished the protocol handshake (`initialize`, `initialized`) with the server. */
  handshakeDone: boolean;
  /** A page that failed to load or a renderer that was gone, as the window reported it. */
  pageProblems: readonly string[];
  /** The server exited before the audit ended, with its status. */
  serverExit: number | null;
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
