import { describe, expect, it } from "vitest";

import vectors from "../../../ragon-rs/web/vectors/approval-scope.json";
import remote from "../../../ragon-rs/web/vectors/remote-approval.json";
import { approvalScope, askedItem, askedOf, isApproval, mayAnswer, mayAnswerFrom, noteItems, noteSnapshot, same, stillSeen, type Newest } from "./approval-scope";

describe("the scope of an approval", () => {
  // The phone page's own list is held to the same cases (ragon-rs/web/tests/phone_page.mjs).
  for (const { name, method, params, approve, shown, ...item } of vectors.cases as { name: string; method: string; params: Record<string, unknown>; approve: boolean; ran?: string; changes?: unknown[]; shown: { files: string[] } & Record<string, unknown> }[]) {
    it(name, () => {
      const asked = item.changes ? { type: "fileChange", id: "i1", changes: item.changes } : { type: "commandExecution", id: "i1", command: item.ran ?? "" };
      const known = askedItem([{ items: [{ type: "agentMessage", id: "i0" }, asked] }], params);
      const { lines, ...scope } = approvalScope(method, params, known);
      expect({ ...scope, files: known.files, lines: lines.map(({ label, value }) => [label, value]) }).toEqual(shown);
      expect(mayAnswer(method, params, known, { decision: "accept" })).toBe(approve);
      expect(mayAnswer(method, params, known, { decision: "accept" }, false), "not known to be complete").toBe(false);
      expect(mayAnswer(method, params, known, { decision: "decline" }, false)).toBe(true);
    });
  }

  it("shows the older requests and the request for permissions whole", () => {
    const run = approvalScope("execCommandApproval", { conversationId: "c", callId: "x", approvalId: null, command: ["ls", "-l"], cwd: "/work", reason: "to look", parsedCmd: [] });
    expect(run).toEqual({ command: "ls -l", reason: "to look", lines: [{ label: "In folder", value: "/work" }], unshown: [] });
    const patch = approvalScope("applyPatchApproval", { conversationId: "c", callId: "x", fileChanges: { "a.ts": { type: "delete", content: "" } }, reason: null, grantRoot: "/srv" });
    expect(patch.lines).toEqual([{ label: "Write anywhere under, until this session ends", value: "/srv" }, { label: "Files", value: "Delete a.ts" }]);
    const more = approvalScope("item/permissions/requestApproval", { threadId: "t", cwd: "/work", environmentId: "local", permissions: { network: { enabled: true }, fileSystem: { read: null, write: ["/srv"], owner: "x" } } });
    expect(more.lines).toEqual([{ label: "In folder", value: "/work" }, { label: "Network access", value: "on, to any host" }, { label: "May write", value: "/srv" }]);
    expect(more.unshown).toEqual(["permissions.fileSystem.owner"]);
    expect(approvalScope("item/other/requestApproval", {}).unshown).toEqual(["item/other/requestApproval"]);
  });

  it("does not know the files of an older change request that leaves out, empties or garbles one", () => {
    const patch = (fileChanges: unknown) => approvalScope("applyPatchApproval", { conversationId: "c", callId: "x", fileChanges });
    const known = { "a.ts": { type: "add", content: "" } };
    expect(patch({ ...known, "b.ts": { type: "update", unified_diff: "", move_path: "c.ts" } })).toMatchObject({ lines: [{ label: "Files", value: "Create a.ts\nMove b.ts to c.ts" }], unshown: [] });
    for (const changes of [undefined, null, {}, [], "a.ts", { ...known, "b.ts": { type: "chmod" } }, { ...known, "b.ts": null }, { ...known, "b.ts": { type: "delete", content: "", mode: "0777" } }]) {
      expect(patch(changes), JSON.stringify(changes)).toMatchObject({ lines: [], unshown: ["fileChanges"] });
    }
  });
});

describe("the one decision about an answer", () => {
  const RUN = "item/commandExecution/requestApproval", CHANGE = "item/fileChange/requestApproval", MORE = "item/permissions/requestApproval";
  const files = { files: ["Create a.ts"] };
  const permissions = { network: { enabled: true }, fileSystem: null };
  const rule = { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["ls"] } };
  it.each([
    ["the wider answer without a list", RUN, { command: "ls" }, { decision: "acceptForSession" }, true],
    ["the wider answer a list leaves out", RUN, { command: "ls", availableDecisions: ["accept"] }, { decision: "acceptForSession" }, false],
    ["a rule the request lists", RUN, { command: "ls", availableDecisions: ["accept", rule] }, { decision: rule }, true],
    ["another rule than the one it lists", RUN, { command: "ls", availableDecisions: ["accept", rule] }, { decision: { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["rm"] } } }, false],
    ["the wider answer for a change", CHANGE, {}, { decision: "acceptForSession" }, true],
    ["the wider answer a change's list leaves out", CHANGE, { availableDecisions: ["accept"] }, { decision: "acceptForSession" }, false],
    ["an answer a change does not have", CHANGE, {}, { decision: "approved" }, false],
    ["what a permission request asks for", MORE, { permissions }, { permissions: { network: { enabled: true } } }, true],
    ["more than a permission request asks for", MORE, { permissions }, { permissions: { fileSystem: { write: ["/"] } } }, false],
    ["nothing, for permissions that cannot be shown", MORE, { permissions: { clipboard: true } }, { permissions: {} }, true],
    ["an older command", "execCommandApproval", { command: ["ls"] }, { decision: "approved" }, true],
    ["an older change without its files", "applyPatchApproval", {}, { decision: "approved" }, false],
    ["a method that is not known", "item/other/requestApproval", {}, { decision: "accept" }, false],
    ["an answer with nothing in it", RUN, { command: "ls" }, {}, false],
  ])("%s", (_name, method, params, answer, allowed) => {
    expect(mayAnswer(method, params, files, answer)).toBe(allowed);
  });

  it("is asked about approvals, not about other questions", () => {
    expect([RUN, CHANGE, MORE, "execCommandApproval", "applyPatchApproval", "item/tool/requestUserInput", "toString"].map(isApproval)).toEqual([true, true, true, true, true, false, false]);
  });

  // The hub and the agent are held to the same cases (sync_live.rs).
  it.each(remote.cases.map((entry) => [entry.name, entry] as const))("from another device: %s", (_name, { params, decision, whole, shown, allowed }) => {
    expect(mayAnswerFrom(params, decision, { whole, shown })).toBe(allowed);
  });
});

type Step = { method?: string; params?: unknown; snapshot?: unknown[] };
const after = (steps: readonly unknown[]): Newest => (steps as Step[]).reduce<Newest>((known, step) => (step.snapshot ? noteSnapshot(known, step.snapshot) : noteItems(known, step.method!, step.params)), {});

describe("the newest message of an item", () => {
  // The phone page and every card of the app are held to the same cases.
  it.each(vectors.newest.map((entry) => [entry.name, entry] as const))("%s", (_name, { steps, request, files, command, approve }) => {
    const item = askedOf(after(steps), request.params);
    expect({ files: item.files, command: approvalScope(request.method, request.params, item).command }).toEqual({ files, command });
    expect(mayAnswer(request.method, request.params, item, { decision: "accept" })).toBe(approve);
    expect(mayAnswer(request.method, request.params, item, { decision: "decline" })).toBe(true);
  });

  it("is not that of another item, whatever its id", () => {
    const known = after([{ method: "item/started", params: { item: { type: "fileChange", id: "__proto__", changes: [{ path: "a.ts", kind: { type: "add" }, diff: "" }] } } }]);
    expect(askedOf(known, { itemId: "__proto__" }).files).toEqual(["Create a.ts"]);
    for (const itemId of ["constructor", "", null, undefined, 7]) expect(askedOf(known, { itemId }).files).toEqual([]);
  });

  it("stays when a message is about no item", () => {
    const known = after(vectors.newest[0].steps);
    for (const method of ["turn/diff/updated", "item/agentMessage/delta", "serverRequest/resolved", "thread/closed"]) expect(noteItems(known, method, { itemId: "f1" })).toBe(known);
  });
});

describe("what another device showed", () => {
  // The hub and the agent are held to the same cases (sync_live.rs).
  it.each(remote.seen.map((entry) => [entry.name, entry] as const))("%s", (_name, { steps, request, seen, current }) => {
    expect(stillSeen(request.method, request.params, after(steps), seen)).toBe(current);
  });

  it("is compared by value, not by the order of its fields", () => {
    expect(same({ a: [1, { b: null, c: "x" }], d: true }, { d: true, a: [1, { c: "x", b: null }] })).toBe(true);
    for (const other of [{ a: [1, { b: null }], d: true }, { a: [1, { b: null, c: "x" }], d: true, e: null }, { a: { 0: 1, 1: { b: null, c: "x" } }, d: true }, null, [], { a: ["1", { b: null, c: "x" }], d: true }]) {
      expect(same({ a: [1, { b: null, c: "x" }], d: true }, other)).toBe(false);
    }
  });
});
