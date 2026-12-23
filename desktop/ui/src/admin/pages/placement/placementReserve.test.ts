import { describe, expect, it } from "vitest";
import { setRule } from "./placementFlow";

describe("placement.set reservation keys", () => {
  it("sends a group reservation as reservedGroup and never as reservedUser", async () => {
    const sent: Array<Record<string, unknown>> = [];
    const transport = { run: async (_action: string, inputs: Record<string, unknown>) => { sent.push(inputs); return {}; } };
    expect(await setRule(transport, "alpha", true, { kind: "group", name: "team" })).toBe(true);
    expect(sent).toEqual([{ node: "alpha", accepts: true, reservedGroup: "team" }]);
    expect(sent[0]).not.toHaveProperty("reservedUser");
    expect(sent[0]).not.toHaveProperty("reservedFor");
  });
});
