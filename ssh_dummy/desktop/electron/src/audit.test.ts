import { describe, expect, it } from "vitest";
import vm from "node:vm";

import {
  AUDIT_INSTALL_OBSERVERS_SCRIPT,
  AUDIT_READ_SNAPSHOT_SCRIPT,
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

  it("re-reads live .composer presence at exit and captures post-mount React unmounts and uncaught page errors", () => {
    let composerPresent = true;
    const listeners = new Map<string, ((event: unknown) => void)[]>();
    class FakeErrorEvent {
      constructor(readonly message: string, readonly error?: unknown) {}
    }
    const windowObj: Record<string, unknown> = {
      addEventListener: (type: string, handler: (event: unknown) => void) => {
        const list = listeners.get(type) ?? [];
        list.push(handler);
        listeners.set(type, list);
      },
    };
    const context = vm.createContext({
      window: windowObj,
      ErrorEvent: FakeErrorEvent,
      Error,
      document: {
        querySelector: (selector: string) => (selector === ".composer" && composerPresent ? { nodeName: "FOOTER" } : null),
      },
    });

    vm.runInContext(AUDIT_INSTALL_OBSERVERS_SCRIPT, context);
    // Initial paint has .composer mounted.
    expect(mergeAuditSnapshot([], vm.runInContext(AUDIT_READ_SNAPSHOT_SCRIPT, context))).toEqual({
      composerMounted: true,
      pageProblems: [],
    });

    // Simulate a post-handshake render throw that unmounts #root (removing .composer) and fires ErrorEvent + unhandledrejection.
    composerPresent = false;
    for (const handler of listeners.get("error") ?? []) {
      handler({ target: "img" }); // non-ErrorEvent resource error is ignored
      handler(new FakeErrorEvent("Uncaught Error: post-handshake crash", new Error("post-handshake crash")));
    }
    for (const handler of listeners.get("unhandledrejection") ?? []) {
      handler({ reason: new Error("async boot failure") });
    }

    const merged = mergeAuditSnapshot(
      ["uncaught page error: Error: post-handshake crash"],
      vm.runInContext(AUDIT_READ_SNAPSHOT_SCRIPT, context),
    );
    expect(merged).toEqual({
      composerMounted: false,
      pageProblems: [
        "uncaught page error: Error: post-handshake crash",
        "unhandled promise rejection: Error: async boot failure",
      ],
    });
    expect(auditVerdict({ ...GOOD, composerMounted: merged.composerMounted, pageProblems: merged.pageProblems })).toEqual({
      code: 1,
      problems: [
        "uncaught page error: Error: post-handshake crash",
        "unhandled promise rejection: Error: async boot failure",
        "the window did not mount .composer",
      ],
    });

    // An unreachable renderer fails closed instead of keeping an earlier mount state.
    expect(mergeAuditSnapshot([], null)).toEqual({
      composerMounted: false,
      pageProblems: ["the window's composer could not be inspected"],
    });
  });
});
