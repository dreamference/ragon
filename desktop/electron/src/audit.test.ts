import { describe, expect, it } from "vitest";

import {
  readAuditSnapshot,
  auditConsoleProblem,
  auditVerdict,
  mergeAuditSnapshot,
} from "./audit";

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
    expect(auditVerdict({ ...GOOD, pageProblems: ["uncaught page error: Error: boom"] })).toEqual({
      code: 1,
      problems: ["uncaught page error: Error: boom"],
    });
    expect(auditVerdict({ ...GOOD, serverExit: 101 }).problems.join()).toMatch(/status 101/);
  });

  it("extracts uncaught renderer errors and unhandled promise rejections from console-message without tripping on ordinary logs", () => {
    expect(auditConsoleProblem({ level: "error", message: "Uncaught Error: blank white screen\n    at boot.tsx:22" })).toBe(
      "uncaught page error: Uncaught Error: blank white screen",
    );
    expect(auditConsoleProblem({ level: "error", message: "Uncaught (in promise) Error: boot failed" })).toBe(
      "uncaught page error: Uncaught (in promise) Error: boot failed",
    );
    expect(auditConsoleProblem({}, 3, "Uncaught TypeError: bad render", 14, "app://-/index.js")).toBe(
      "uncaught page error: Uncaught TypeError: bad render",
    );
    expect(auditConsoleProblem({ level: "error", message: "ordinary console.error output" })).toBeNull();
    expect(auditConsoleProblem({ level: "info", message: "Uncaught looking info line" })).toBeNull();
  });

  it("asks Chromium at exit whether .composer is still mounted, and lets go of the debugger either way", async () => {
    const calls: string[] = [];
    const devtools = (found: number, broken = false) => ({
      attach: () => void calls.push("attach"),
      detach: () => void calls.push("detach"),
      sendCommand: async (method: string, params?: Record<string, unknown>) => {
        calls.push(method);
        if (broken) throw new Error("the page is gone");
        if (method === "DOM.getDocument") return { root: { nodeId: 1 } };
        expect(params).toEqual({ nodeId: 1, selector: ".composer" });
        return { nodeId: found };
      },
    });
    expect(await readAuditSnapshot(devtools(7))).toEqual({ composerMounted: true });
    expect(calls).toEqual(["attach", "DOM.getDocument", "DOM.querySelector", "detach"]);

    // A render throw unmounted #root after first paint; console-message recorded the throw.
    const gone = await readAuditSnapshot(devtools(0));
    const problem = auditConsoleProblem({ level: "error", message: "Uncaught (in promise) Error: async boot failure" });
    const merged = mergeAuditSnapshot([problem ?? ""], gone);
    expect(merged).toEqual({
      composerMounted: false,
      pageProblems: ["uncaught page error: Uncaught (in promise) Error: async boot failure"],
    });
    expect(auditVerdict({ ...GOOD, composerMounted: merged.composerMounted, pageProblems: merged.pageProblems }).code).toBe(1);

    calls.length = 0;
    await expect(readAuditSnapshot(devtools(7, true))).rejects.toThrow("the page is gone");
    expect(calls).toEqual(["attach", "DOM.getDocument", "detach"]);
  });
});
