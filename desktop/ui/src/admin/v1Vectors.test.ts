import { describe, expect, it } from "vitest";
import vectors from "../../../../conformance/admin-api/vectors/policy.json";
import { ADMIN_ROUTES, type AdminRoute } from "./generated/routes";
import { destructive, withBools } from "./v1Send";

type Row = { action: string; confirm: boolean; when?: { field: string; equals?: unknown; present?: boolean; confirm?: boolean }[] };

describe("the page confirms what the conformance matrix says needs confirming", () => {
  it("takes a false boolean as absent, as the node does (admin_present)", () => {
    const route: AdminRoute = { method: "POST", path: "", binding: "catalogue", dangerWhen: [{ field: "flag", present: true }] };
    expect(destructive(route, { flag: false })).toBe(false);
    expect(destructive(route, { flag: true })).toBe(true);
    expect(destructive(route, {})).toBe(false);
  });

  it("for every action with a route", () => {
    const wrong: string[] = [];
    for (const row of vectors.actions as Row[]) {
      const route = (ADMIN_ROUTES as Record<string, AdminRoute>)[row.action];
      if (!route) continue;
      if (destructive(route, withBools(row.action, {})) !== row.confirm) wrong.push(row.action);
      for (const rule of row.when ?? []) {
        const inputs = withBools(row.action, { [rule.field]: rule.present ? "x" : rule.equals });
        if (destructive(route, inputs) !== (row.confirm || !!rule.confirm)) wrong.push(`${row.action} with ${rule.field}`);
      }
    }
    expect(wrong).toEqual([]);
  });
});
