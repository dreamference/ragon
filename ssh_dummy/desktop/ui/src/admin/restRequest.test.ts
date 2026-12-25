import { describe, expect, it } from "vitest";
import { ADMIN_ROUTES, type AdminRoute, type OperationId } from "./generated/routes";
import { buildRequest, PREFIX, restRequest, type RestCall } from "./restRequest";

const node = "node-a";

describe("restRequest", () => {
  it("builds a request for every operation in the registry", () => {
    for (const operation of Object.keys(ADMIN_ROUTES) as OperationId[]) {
      const params = { id: "x", list: "x" };
      const route: AdminRoute = ADMIN_ROUTES[operation];
      const confirmTarget = route.confirmHeader ? "x" : undefined;
      const request = restRequest({ operation, node, params, confirmTarget });
      expect(request.url.startsWith(`${PREFIX}/`), operation).toBe(true);
      expect(request.url, operation).not.toContain("{");
    }
  });

  it("puts a read's inputs in the query and repeats a list's name", () => {
    const request = restRequest({ operation: "node.status", node, inputs: { name: ["a", "b"] } });
    expect(request).toEqual({
      method: "GET",
      url: `${PREFIX}/nodes/node-a/membership/status?name=a&name=b`,
      headers: {},
    });
  });

  it("sends a change as flat JSON with its request id and step-up", () => {
    const request = restRequest({ operation: "server.start", node, inputs: {}, nonce: "n1", stepUp: "s1" });
    expect(request.method).toBe("POST");
    expect(request.url).toBe(`${PREFIX}/nodes/node-a/server:start`);
    expect(request.headers).toEqual({
      "Content-Type": "application/json", "Idempotency-Key": "n1", "Admin-Step-Up": "s1",
    });
    expect(request.body).toBe("{}");
  });

  it("names the node as the target of a node-wide confirmation", () => {
    const request = restRequest({ operation: "server.stop", node, confirm: true });
    expect(JSON.parse(request.body!)).toEqual({
      confirm: { action: "server.stop", nodeId: node, target: node },
    });
  });

  it("refuses values that would change the path, and confirmations on a read", () => {
    expect(() => restRequest({ operation: "getOperation", node, params: { id: "a/b" } })).toThrow();
    expect(() => restRequest({ operation: "server.start" })).toThrow();
    expect(() => restRequest({ operation: "node.status", node, confirm: true })).toThrow();
  });

  it("sends every header-confirmed delete with its target and no body", () => {
    const confirmed = (Object.keys(ADMIN_ROUTES) as OperationId[])
      .filter(id => (ADMIN_ROUTES[id] as AdminRoute).confirmHeader);
    expect(confirmed.sort()).toEqual([
      "clearSession", "clearSessions", "deleteSelf", "revokeDevice", "revokeOwnKey", "unlink",
    ]);
    for (const operation of confirmed) {
      const params = { id: "x" };
      const request = restRequest({ operation, params, confirmTarget: "someone" });
      expect(request.method).toBe("DELETE");
      expect(request.headers).toEqual({ "Admin-Confirm-Target": "someone" });
      expect(request.body).toBeUndefined();
      expect(() => restRequest({ operation, params })).toThrow();
      expect(() => restRequest({ operation, params, confirm: true })).toThrow();
      expect(() => restRequest({ operation, params, confirmTarget: "" })).toThrow();
      expect(() => restRequest({ operation, params, confirmTarget: "a\r\nb" })).toThrow();
      expect(() => restRequest({ operation, params, confirmTarget: "a", inputs: { x: "y" } })).toThrow();
    }
  });

  it("gives a delete without a confirmation no body either", () => {
    expect(restRequest({ operation: "signOut" })).toEqual({
      method: "DELETE", url: `${PREFIX}/access/session`, headers: {},
    });
    expect(() => restRequest({ operation: "signOut", confirmTarget: "x" })).toThrow();
  });

  const targeted: AdminRoute = { method: "POST", path: "/nodes/{nodeId}/x", binding: "catalogue", targetField: "name" };
  const confirm = (inputs: RestCall["inputs"]) =>
    buildRequest(targeted, { operation: "node.remove", node, inputs, confirm: true });

  it("confirms the selected input, or the node when it is absent", () => {
    expect(JSON.parse(confirm({ name: "other" }).body!).confirm).toEqual({
      action: "node.remove", nodeId: node, target: "other",
    });
    expect(JSON.parse(confirm({}).body!).confirm.target).toBe(node);
  });

  it("refuses a collection or an empty value as the target, and an unsnapshotted fleet run", () => {
    expect(() => confirm({ name: ["a", "b"] })).toThrow();
    expect(() => confirm({ name: "" })).toThrow();
    expect(() => restRequest({ operation: "fleet.run", node, confirm: true })).toThrow();
    expect(
      JSON.parse(
        restRequest({
          operation: "fleet.run",
          node,
          inputs: { action: "update.run", inputs: {}, tag: "gpu" },
          confirm: "snap-123",
        }).body!,
      ).confirm,
    ).toEqual({ action: "fleet.run", nodeId: node, target: "snap-123" });
    expect(() => restRequest({ operation: "fleet.run", node, confirm: "" })).toThrow();
  });

  it("carries a review ticket, with its phrase only when given", () => {
    const call = { operation: "server.start", node } as const;
    const plain = restRequest({ ...call, review: { ticket: "t1" } });
    expect(plain.headers["Admin-Review"]).toBe("t1");
    expect(plain.body).toBe("{}");
    const typed = restRequest({ ...call, review: { ticket: "t1", phrase: "stop it" } });
    expect(JSON.parse(typed.body!)).toEqual({ confirmPhrase: "stop it" });
    expect(() => restRequest({ ...call, review: { ticket: "" } })).toThrow();
  });

  it("refuses the reserved words as inputs, and a request id on a read", () => {
    for (const inputs of [{ confirm: { target: node } }, { confirmPhrase: "x" }]) {
      expect(() => restRequest({ operation: "server.stop", node, inputs })).toThrow("reserved");
    }
    expect(() => restRequest({ operation: "node.status", node, nonce: "n" })).toThrow();
  });
});
