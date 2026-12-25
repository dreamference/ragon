import { describe, expect, it } from "vitest";
import { matches, mockAudit, exportText, type AuditLine } from "./pages/audit/auditSource";
import { readMoveJob } from "./pages/nodes/move/moveFlow";
import { powerRefusal } from "./pages/power/powerFlow";

const record = { id: "job", node: "p", action: "node.primary" };

describe("readMoveJob: states and identity the move page must not misread", () => {
  it("keeps following a move that is queued, running or being cancelled", () => {
    for (const state of ["queued", "running", "cancelling"]) {
      expect(readMoveJob({ ...record, state }, "p", "job")).toEqual({ state: "running" });
    }
  });
  it("ends a cancelled move as cancelled, with no answer attached", () => {
    const move = { ok: true, primary: "t", steps: [], manual: [] };
    expect(readMoveJob({ ...record, state: "cancelled", result: { summary: "x", move } }, "p", "job")).toEqual({ state: "cancelled" });
  });
  it("refuses a record that is not this move: another id, another action, null, or a non-object", () => {
    const ok = { ...record, state: "running" };
    expect(() => readMoveJob({ ...ok, id: "other" }, "p", "job")).toThrow();
    expect(() => readMoveJob({ ...ok, action: "node.reboot" }, "p", "job")).toThrow();
    expect(() => readMoveJob(null, "p", "job")).toThrow();
    expect(() => readMoveJob(undefined, "p", "job")).toThrow();
  });
  it("gives a finished move an empty summary when the outcome carries none", () => {
    const move = { ok: true, primary: "t", steps: [], manual: [] };
    expect(readMoveJob({ ...record, state: "succeeded", result: { move } }, "p", "job")).toEqual({ state: "done", result: { ...move, summary: "" } });
  });
});

describe("powerRefusal with an unreadable job list", () => {
  const broken = async () => { throw new Error("down"); };
  it("refuses as unknown unless forced", async () => {
    expect(await powerRefusal(broken, "n1", false)).toMatchObject({ phase: "refused", running: ["unknown"] });
  });
  it("lets a forced request through", async () => {
    expect(await powerRefusal(broken, "n1", true)).toBeNull();
  });
  it("ignores jobs that are not running", async () => {
    const jobs = async () => [{ id: "j", node: "n1", label: "x", state: "cancelled" as const, log: [] }];
    expect(await powerRefusal(jobs, "n1", false)).toBeNull();
  });
});

describe("audit lines of a cancelled operation", () => {
  const line: AuditLine = { when: "2026-12-01T09:00:00Z", who: "a", what: "server.stop", node: "primary", result: "cancelled", via: "page" };
  it("match only 'any' or 'cancelled', never ok, failed or refused", () => {
    const q = { from: "2026-12-01", to: "2026-12-01" };
    expect(matches(line, { ...q, result: "any" })).toBe(true);
    for (const result of ["ok", "failed", "refused"] as const) expect(matches(line, { ...q, result })).toBe(false);
  });
  it("export keeps the cancelled result as written", () => {
    expect(JSON.parse(exportText([line]).trim()).result).toBe("cancelled");
  });
  it("the sample audit never lists a cancelled line", async () => {
    expect((await mockAudit().search({ from: "2026-12-01", to: "2026-12-31", result: "any" })).some(l => l.result === "cancelled")).toBe(false);
  });
});
