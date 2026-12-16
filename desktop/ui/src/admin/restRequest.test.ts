import { describe, expect, it } from "vitest";
import { ADMIN_ROUTES, type OperationId } from "./generated/routes";
import { PREFIX, restRequest } from "./restRequest";

const node = "node-a";

describe("restRequest", () => {
  it("builds a request for every operation in the registry", () => {
    for (const operation of Object.keys(ADMIN_ROUTES) as OperationId[]) {
      const params = { id: "x", list: "x" };
      const request = restRequest({ operation, node, params });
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
});
