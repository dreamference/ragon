import { describe, expect, it } from "vitest";
import { PREFIX, restRequest } from "./restRequest";
import { readMoveJob } from "./pages/nodes/move/moveFlow";

const node = "node-a";

describe("restRequest edges", () => {
  it("refuses dot segments and an operation that is only an object property", () => {
    expect(() => restRequest({ operation: "getOperation", node, params: { id: ".." } })).toThrow("path");
    expect(() => restRequest({ operation: "getOperation", node, params: { id: "." } })).toThrow("path");
    expect(() => restRequest({ operation: "getOperation", node: "a?b", params: { id: "x" } })).toThrow("path");
    expect(() => restRequest({ operation: "toString" as never, node })).toThrow("operation");
    expect(() => restRequest({ operation: "constructor" as never, node })).toThrow("operation");
  });
  it("carries a review ticket on a read as a header, and drops undefined inputs", () => {
    const request = restRequest({ operation: "node.status", node, inputs: { a: undefined, b: "1" }, review: { ticket: "t9" } });
    expect(request.url).toBe(`${PREFIX}/nodes/${node}/membership/status?b=1`);
    expect(request.headers).toEqual({ "Admin-Review": "t9" });
    expect(() => restRequest({ operation: "node.status", node, review: { ticket: "a\nb" } })).toThrow("header");
    expect(() => restRequest({ operation: "node.status", node, review: { ticket: "t", phrase: "x" } })).toThrow("read");
  });
  it("binds a server-issued snapshot confirmation to the action and node", () => {
    const request = restRequest({ operation: "node.primary", node, inputs: { primaryId: "n2" }, confirm: "snap-1" });
    expect(JSON.parse(request.body!)).toEqual({ primaryId: "n2", confirm: { action: "node.primary", nodeId: node, target: "snap-1" } });
    expect(() => restRequest({ operation: "node.primary", inputs: {}, confirm: "snap-1" })).toThrow();
  });
});

describe("readMoveJob edges", () => {
  const record = { id: "job", node: "p", action: "node.primary", state: "running" };
  it("treats cancelling as still running and cancelled as final without an answer", () => {
    expect(readMoveJob({ ...record, state: "cancelling" }, "p", "job")).toEqual({ state: "running" });
    expect(readMoveJob({ ...record, state: "cancelled", result: { summary: "x" } }, "p", "job")).toEqual({ state: "cancelled" });
  });
  it("refuses a record of another job, action, or no record", () => {
    expect(() => readMoveJob({ ...record, id: "other" }, "p", "job")).toThrow();
    expect(() => readMoveJob({ ...record, action: "node.reboot" }, "p", "job")).toThrow();
    expect(() => readMoveJob(null, "p", "job")).toThrow();
  });
  it("gives a missing summary as empty text beside the move's answer", () => {
    const move = { ok: true, primary: "t", steps: [], manual: [] };
    expect(readMoveJob({ ...record, state: "succeeded", result: { move } }, "p", "job")).toEqual({ state: "done", result: { ...move, summary: "" } });
  });
});
