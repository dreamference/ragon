import { describe, expect, it } from "vitest";

import vectors from "../../../ragon-rs/web/vectors/approval-scope.json";
import { approvalScope, askedItem } from "./approval-scope";

describe("the scope of an approval", () => {
  // The phone page's own list is held to the same cases (ragon-rs/web/tests/phone_page.mjs).
  for (const { name, method, params, shown, ...item } of vectors.cases as { name: string; method: string; params: Record<string, unknown>; ran?: string; changes?: unknown[]; shown: { files: string[] } & Record<string, unknown> }[]) {
    it(name, () => {
      const asked = item.changes ? { type: "fileChange", id: "i1", changes: item.changes } : { type: "commandExecution", id: "i1", command: item.ran ?? "" };
      const known = askedItem([{ items: [{ type: "agentMessage", id: "i0" }, asked] }], params);
      const { lines, ...scope } = approvalScope(method, params, known);
      expect({ ...scope, files: known.files, lines: lines.map(({ label, value }) => [label, value]) }).toEqual(shown);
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
});
