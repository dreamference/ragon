import { describe, expect, it } from "vitest";

import answers from "../../../ragon-rs/web/vectors/approval-answers.json";
import vectors from "../../../ragon-rs/web/vectors/approval-scope.json";
import remote from "../../../ragon-rs/web/vectors/remote-approval.json";
import { approvalScope, Asked, askedItem, isApproval, mayAnswer, mayAnswerFrom, same } from "./approval-scope";

type Step = { method?: string; params?: unknown; snapshot?: unknown[] };
type Request = { method: string; params: Record<string, unknown> };
/** A connection on which these messages came, one after another. */
function after(messages: readonly unknown[]): Asked {
  const asked = new Asked();
  for (const message of messages as Step[]) asked.take(message.snapshot ? { id: "read", result: { thread: { id: "t1", turns: [{ id: "u1", items: message.snapshot }] } } } : message);
  return asked;
}

describe("the scope of an approval", () => {
  // The phone page's own list is held to the same cases (ragon-rs/web/tests/phone_page.mjs).
  for (const { name, method, params, approve, shown, ...item } of vectors.cases as { name: string; method: string; params: Record<string, unknown>; approve: boolean; ran?: string; changes?: unknown[]; shown: { files: string[] } & Record<string, unknown> }[]) {
    it(name, () => {
      const asked = item.changes ? { type: "fileChange", id: "i1", status: "inProgress", changes: item.changes } : { type: "commandExecution", id: "i1", status: "inProgress", command: item.ran ?? "" };
      const { threadId, turnId } = params;
      const known = askedItem(after([...[{ type: "agentMessage", id: "i0" }, asked].map((told) => ({ method: "item/started", params: { threadId, turnId, item: told } })), { id: 1, method, params }]).seen(1));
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

const ACCEPT = { decision: "accept" };

describe("what an item said when its approval was asked", () => {
  // The phone page and every card of the app are held to the same cases.
  it.each(vectors.newest.map((entry) => [entry.name, entry] as const))("%s", (_name, { steps, files, command, approve, waiting, ...rest }) => {
    const request = rest.request as Request;
    const item = askedItem(after([...steps, { ...request, id: 1 }]).seen(1));
    expect({ files: item.files, command: approvalScope(request.method, request.params, item).command }).toEqual({ files, command });
    expect((item as { state?: string }).state).toBe((rest as { state?: string }).state);
    expect(mayAnswer(request.method, request.params, item, ACCEPT)).toBe(approve);
    expect(mayAnswer(request.method, request.params, item, { decision: "decline" })).toBe(true);
    // The same messages, all but the first after the request.
    const [first, ...later] = steps;
    const late = askedItem(after([first, { ...request, id: 1 }, ...later]).seen(1));
    expect(mayAnswer(request.method, request.params, late, ACCEPT), "waiting").toBe(waiting);
    expect(mayAnswer(request.method, request.params, late, { decision: "decline" })).toBe(true);
  });

  it("is not that of another item, whatever its id", () => {
    const told = { method: "item/started", params: { threadId: "t1", turnId: "u1", item: { type: "fileChange", id: "__proto__", status: "inProgress", changes: [{ path: "a.ts", kind: { type: "add" }, diff: "" }] } } };
    const files = (itemId: unknown) => askedItem(after([told, { id: 1, method: "item/fileChange/requestApproval", params: { threadId: "t1", turnId: "u1", itemId } }]).seen(1)).files;
    expect(files("__proto__")).toEqual(["Create a.ts"]);
    for (const itemId of ["constructor", "", null, undefined, 7]) expect(files(itemId)).toEqual([]);
  });

  it("stays when a message is about no item, and changes nothing of what waits", () => {
    const request = { ...vectors.newest[0].request, id: 1 };
    const asked = after([...vectors.newest[0].steps, request]);
    const before = asked.version;
    for (const method of ["turn/diff/updated", "item/agentMessage/delta", "thread/closed"]) asked.take({ method, params: { threadId: "t1", turnId: "u1", itemId: "f1" } });
    asked.take({ method: "serverRequest/resolved", params: { threadId: "t1", requestId: 2 } });
    asked.take(request);
    expect(asked.version).toBe(before);
    expect(askedItem(asked.seen(1)).files).toEqual(vectors.newest[0].files);
  });

  it("is kept for a request however many items come after, and only so many without one", () => {
    const told = (id: string) => ({ method: "item/started", params: { threadId: "t1", turnId: "u1", item: { type: "commandExecution", id, status: "inProgress", command: "ls" } } });
    const request = (id: string) => ({ id, method: "item/commandExecution/requestApproval", params: { threadId: "t1", turnId: "u1", itemId: id } });
    const asked = after([told("a"), request("a"), told("b"), ...Array.from({ length: 300 }, (_, index) => told(`other-${index}`)), request("b")]);
    expect([asked.seen("a")!.item, asked.seen("b")!.item]).toEqual([{ command: "ls" }, null]);
  });

  const command = (id: string, method = "item/started", status = "inProgress") => ({ method, params: { threadId: "t1", turnId: "u1", item: { type: "commandExecution", id, status, command: "ls" } } });
  /** Whether an approval and a refusal of a request about this item are sent, asked now. */
  const answered = (asked: Asked, itemId: string, params: object = { command: "ls" }, kind = "commandExecution") => {
    asked.take({ id: 7, method: `item/${kind}/requestApproval`, params: { threadId: "t1", turnId: "u1", itemId, ...params } });
    const [grant, refuse] = kind === "permissions" ? [{ permissions: { network: { enabled: true } } }, { permissions: {} }] : [ACCEPT, { decision: "decline" }];
    return [{ result: grant, seen: asked.seen(7) }, { result: refuse }].map((answer) => asked.refusal({ id: 7, ...answer }) === null);
  };
  const MORE = { permissions: { network: { enabled: true } } };
  const HOST = { networkApprovalContext: { host: "a.example", protocol: "https" } };

  it("stays over however many items come after its end", () => {
    const asked = after([command("long"), ...["ended", "again"].flatMap((id) => [command(id), command(id, "item/completed", "failed")])]);
    for (let n = 0; n < 600; n += 1) for (const message of [command(`i${n}`), command(`i${n}`, "item/completed", "completed")]) asked.take(message);
    expect(answered(asked, "ended")).toEqual([false, true]);
    expect(asked.seen(7)!.state).toBe("over");
    // Which command it was is not known any more: nothing begins it again.
    asked.take(command("again"));
    expect(answered(asked, "again")).toEqual([false, true]);
    // One that is in progress, and one that was never told, are not taken for it.
    expect(answered(asked, "long")).toEqual([true, true]);
    expect(answered(asked, "host", HOST)).toEqual([true, true]);
    expect(answered(asked, "more", MORE, "permissions")).toEqual([true, true]);
  });

  it("is not known on a connection that told more items than can be kept", () => {
    const asked = new Asked();
    const message = (n: number) => asked.take({ method: "item/started", params: { threadId: "t1", turnId: "u1", item: { type: "agentMessage", id: `m${n}`, text: "" } } });
    for (let n = 0; n < 65536; n += 1) message(n);
    expect(answered(asked, "new")).toEqual([true, true]);
    const before = asked.clone();
    message(65536);
    expect(answered(asked, "newer")).toEqual([false, true]);
    expect(answered(before, "newer"), "the copy from before goes its own way").toEqual([true, true]);
    asked.clear();
    expect(answered(asked, "newer")).toEqual([true, true]);
  });

  it("is of any kind for a request for permissions", () => {
    const asked = after([{ method: "item/started", params: { threadId: "t1", turnId: "u1", item: { type: "mcpToolCall", id: "m" } } }]);
    expect(answered(asked, "m", MORE, "permissions")).toEqual([true, true]);
    expect(answered(asked, "m")).toEqual([false, true]);
  });

  it("is not carried over to a copy that goes on", () => {
    const asked = after([...vectors.newest[0].steps, { ...vectors.newest[0].request, id: 1 }]);
    const copy = asked.clone();
    asked.clear();
    expect([asked.seen(1), askedItem(copy.seen(1)).files]).toEqual([null, vectors.newest[0].files]);
    expect(askedItem(asked.seen(1)).ended).toBe(true);
  });
});

describe("the last check before an answer is sent", () => {
  // Every component that sends answers is held to the same cases.
  it.each(vectors.orders.map((entry) => [entry.name, entry] as const))("%s", (_name, order) => {
    const { before, files, approve, seen, after: later, passes, waits, declines } = order as typeof order & { waits?: boolean };
    const asked = after(before);
    expect(asked.seen(7)).toEqual(seen);
    const item = askedItem(asked.seen(7));
    expect([item.files, mayAnswer(seen.method, seen.params, item, ACCEPT)]).toEqual([files, approve]);
    const answer = (result: unknown) => ({ id: 7, result, seen });
    if (approve) expect(asked.refusal(answer(ACCEPT))).toBeNull();
    const ended = (later as unknown[]).flatMap((message) => asked.take(message));
    expect(asked.refusal(answer(ACCEPT)) === null).toBe(passes);
    // A refusal needs nothing shown, only a request that waits and that takes it.
    for (const result of [{ decision: "decline" }, { decision: "cancel" }]) expect(asked.refusal({ id: 7, result }) === null).toBe(declines);
    if (waits === false) expect(same(asked.seen(7), seen)).toBe(false);
    // Whatever waits under the id by now, it is not told yes by a card that does not say what it showed.
    expect(asked.refusal({ id: 7, result: ACCEPT })).not.toBeNull();
    if (ended.length) expect(ended).toEqual([{ id: 7, thread: "t1" }]);
  });

  it("lets no approval through that does not say what was shown", () => {
    const { before, seen } = vectors.orders.find((order) => order.passes && order.approve)!;
    const asked = after(before);
    for (const wrong of [undefined, null, {}, { ...seen, item: null }, { ...seen, method: "other" }, { ...seen, params: {} }, { params: seen.params, item: seen.item }]) {
      expect(asked.refusal({ id: 7, result: ACCEPT, seen: wrong }), JSON.stringify(wrong)).not.toBeNull();
    }
    for (const result of [{ decision: "acceptForSession" }, {}, undefined, { permissions: { network: { enabled: true } } }]) expect(asked.refusal({ id: 7, result })).not.toBeNull();
    // Questions that are no approvals, requests of ours and errors are not held to this.
    for (const other of [{ id: 9, result: { answers: {} } }, { id: 7, method: "turn/start", params: {} }, { method: "initialized" }, { id: 7, error: { code: 1 } }]) expect(asked.refusal(other)).toBeNull();
  });

  it("holds an approval to the arrival its host marked, whatever else is the same", () => {
    const { before, seen } = vectors.orders.find((order) => order.passes && order.approve)!;
    const told = before.slice(0, -1), request = before.at(-1)!;
    const asked = after([...told, { ...request, arrival: 1 }]);
    const shown = asked.seen(7);
    expect(shown).toEqual({ ...seen, arrival: 1 });
    // Sent again as it was: the same question.
    asked.take({ ...request, arrival: 1 });
    expect(asked.refusal({ id: 7, result: ACCEPT, seen: shown })).toBeNull();
    // Asked anew: the card before is not for this one.
    expect(asked.take({ ...request, arrival: 2 })).toEqual([{ id: 7, thread: "t1" }]);
    for (const old of [shown, seen]) expect(asked.refusal({ id: 7, result: ACCEPT, seen: old })).not.toBeNull();
    expect(asked.refusal({ id: 7, result: ACCEPT, seen: { ...seen, arrival: 2 } })).toBeNull();
  });

  it("ends no permission request with another request about the same item", () => {
    const request = (id: number, method: string) => ({ id, method, params: { threadId: "t1", turnId: "u1", itemId: "i1", command: "ls", permissions: {} } });
    const asked = after([request(1, "item/permissions/requestApproval")]);
    expect(asked.take(request(2, "item/commandExecution/requestApproval"))).toEqual([]);
    expect(asked.take(request(3, "item/fileChange/requestApproval"))).toEqual([{ id: 2, thread: "t1" }]);
    expect([1, 2, 3].map((id) => asked.seen(id) !== null)).toEqual([true, false, true]);
    // A command of the same item asked under its own approval id is another question.
    expect(asked.take({ id: 4, method: "item/commandExecution/requestApproval", params: { ...request(4, "").params, approvalId: "part-2" } })).toEqual([]);
  });
});

describe("an answer is read by the method of the request that waits", () => {
  type Row = { method: string; approval: boolean; fields: string[]; refuses: Record<string, unknown>[]; grants?: Record<string, unknown> };
  const rows = answers.methods as Row[], approvals = rows.filter((row) => row.approval);
  const params = { threadId: "t1", turnId: "u1", itemId: "i1", command: "ls", permissions: { network: { enabled: true } } };
  const command = { type: "commandExecution", id: "i1", status: "inProgress", command: "ls" };
  const change = { type: "fileChange", id: "i1", status: "inProgress", changes: [{ path: "a.ts", kind: { type: "add" }, diff: "" }] };
  /** A connection on which such a request waits under id 7, after the item it is about. */
  const waitingFor = (method: string) => after([
    { method: "item/started", params: { threadId: "t1", turnId: "u1", item: method === "item/commandExecution/requestApproval" ? command : change } }, { id: 7, method, params },
  ]);
  /** Whether the answer is sent, first without what a card showed, then with what one shows now. */
  const sent = (asked: Asked, answer: object) => [{ id: 7, ...answer }, { id: 7, ...answer, seen: asked.seen(7) }].map((message) => asked.refusal(message) === null);
  /** Whether an answer passes where nothing at all can be approved: a refusal, and nothing else. */
  const refusal = (method: string, answer: object) => mayAnswer(method, params, { files: [], ended: true }, answer, false);
  const words = [...rows.flatMap((row) => row.refuses), ...answers.never] as Record<string, unknown>[];

  it("knows the approvals of the table, and no other method", () => {
    expect(rows.map((row) => [row.method, isApproval(row.method)])).toEqual(rows.map((row) => [row.method, row.approval]));
    expect(approvals).toHaveLength(5);
  });

  it.each(approvals.map((row) => [row.method, row] as const))("%s", (method, { fields, refuses, grants }) => {
    const asked = waitingFor(method);
    for (const answer of words) {
      const refused = refuses.some((own) => same(own, answer)), name = JSON.stringify(answer);
      expect(refusal(method, answer), name).toBe(refused);
      expect(sent(asked, { result: answer })[0], name).toBe(refused);
      // One that is another method's never goes out, whatever was shown.
      if (refused || !Object.keys(answer).every((field) => fields.includes(field))) expect(sent(asked, { result: answer }), name).toEqual([refused, refused]);
    }
    expect(sent(asked, { result: grants })).toEqual([false, true]);
  });

  it.each(approvals.map((row) => [row.method, row] as const))("takes no word of refusal beside what another method's answer holds: %s", (method, { fields, refuses, grants }) => {
    const asked = waitingFor(method);
    const foreign = rows.flatMap((row) => [row.grants ?? {}, ...row.refuses, ...row.fields.map((field) => ({ [field]: null }))]).flatMap((answer) => Object.entries(answer)).filter(([field]) => !fields.includes(field));
    expect(foreign.length).toBeGreaterThan(5);
    for (const own of [...refuses, grants!]) {
      for (const [field, value] of foreign) {
        const answer = { ...own, [field]: value };
        expect(refusal(method, answer), JSON.stringify(answer)).toBe(false);
        expect(sent(asked, { result: answer }), JSON.stringify(answer)).toEqual([false, false]);
      }
    }
  });

  it("does not take a grant of permissions for a refusal because it says decline", () => {
    const asked = waitingFor("item/permissions/requestApproval");
    for (const decision of ["decline", "cancel", "abort", "denied", { denied: { rejection: "no" } }]) {
      const answer = { decision, permissions: { network: { enabled: true } } };
      expect(refusal("item/permissions/requestApproval", answer)).toBe(false);
      expect(sent(asked, { result: answer }), JSON.stringify(decision)).toEqual([false, false]);
    }
  });

  it.each(["item/other/requestApproval", "item/tool/requestUserInput", "toString", ""])("sends no word of refusal to a request of a kind it does not know: %j", (method) => {
    const asked = waitingFor(method);
    for (const answer of words) {
      expect(refusal(method, answer), JSON.stringify(answer)).toBe(false);
      // An answer with neither is another question's, which this does not hold to anything.
      if ("decision" in answer || "permissions" in answer) expect(sent(asked, { result: answer })[0], JSON.stringify(answer)).toBe(answer.decision === null || answer.permissions === null);
    }
  });

  it("sends no word of refusal where no request waits, or one came without a method", () => {
    for (const asked of [after([]), after([{ method: "item/started", params: { threadId: "t1", turnId: "u1", item: change } }, { id: 7, params }])]) {
      for (const { refuses } of approvals) for (const answer of refuses) expect(sent(asked, { result: answer }), JSON.stringify(answer)).toEqual([false, false]);
    }
    expect(mayAnswer(undefined as unknown as string, params, {}, { decision: "decline" })).toBe(false);
  });

  it("does not take a grant for a refusal because an error is beside it", () => {
    for (const { method, grants } of approvals) {
      const asked = waitingFor(method);
      expect(sent(asked, { error: { code: 1 }, result: grants })[0], method).toBe(false);
      expect(sent(asked, { error: { code: 1 } }), method).toEqual([true, true]);
    }
  });
});

describe("what another device showed", () => {
  // The agent is held to the same cases (ragon-rs/web/src/approvals.rs).
  it.each(remote.seen.map((entry) => [entry.name, entry] as const))("%s", (_name, { steps, request, seen, current }) => {
    expect(after([...steps, { ...request, id: 1 }]).passes(1, seen)).toBe(current);
  });

  it("is compared by value, not by the order of its fields", () => {
    expect(same({ a: [1, { b: null, c: "x" }], d: true }, { d: true, a: [1, { c: "x", b: null }] })).toBe(true);
    for (const other of [{ a: [1, { b: null }], d: true }, { a: [1, { b: null, c: "x" }], d: true, e: null }, { a: { 0: 1, 1: { b: null, c: "x" } }, d: true }, null, [], { a: ["1", { b: null, c: "x" }], d: true }]) {
      expect(same({ a: [1, { b: null, c: "x" }], d: true }, other)).toBe(false);
    }
  });
});
