import { describe, expect, it } from "vitest";

import { auditVerdict } from "./audit";

const GOOD = { serverStarted: true, composerMounted: true, handshakeDone: true, pageProblems: [], serverExit: null } as const;

describe("the audit session's verdict", () => {
  it("passes only a started server, a mounted page and a quiet renderer", () => {
    expect(auditVerdict(GOOD)).toEqual({ code: 0, problems: [] });
  });
  it("fails each of the ways a packaged app was seen to fail while its exit status stayed 0", () => {
    expect(auditVerdict({ ...GOOD, serverStarted: false })).toEqual({ code: 1, problems: ["the bundled ragon app-server did not start"] });
    expect(auditVerdict({ ...GOOD, composerMounted: false })).toEqual({ code: 1, problems: ["the window did not mount .composer"] });
    const unanswered = auditVerdict({ ...GOOD, handshakeDone: false }).problems.join();
    expect(unanswered).toMatch(/never completed the app-server handshake.*model server/);
    // A page that mounted and still waits for the server is not a page that did not mount.
    expect(unanswered).not.toMatch(/did not mount/);
    expect(auditVerdict({ ...GOOD, pageProblems: ["the renderer is gone: crashed"], handshakeDone: false })).toEqual({ code: 1, problems: ["the renderer is gone: crashed"] });
    expect(auditVerdict({ ...GOOD, serverExit: 101 }).problems.join()).toMatch(/status 101/);
  });
});
