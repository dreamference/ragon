import { describe, expect, it } from "vitest";
import type { RestRequest } from "./restRequest";
import { sendOnV1, stepUpRequest, type AdminAnswer } from "./v1Send";

const ok: AdminAnswer = { status: 200, body: { ok: true } };
const wire = () => {
  const sent: RestRequest[] = [];
  return { sent, send: async (request: RestRequest) => { sent.push(request); return ok; } };
};
const fields = { action: "server.start", node: "node-a", inputsHash: "h1", password: "pw" };

describe("step-up over v1", () => {
  it("sends a plain step-up without a review header", () => {
    const request = stepUpRequest(fields);
    expect(request.method).toBe("POST");
    expect(Object.keys(request.headers).map(key => key.toLowerCase())).not.toContain("admin-review");
    expect(JSON.stringify(request.body ?? "")).toContain("h1");
  });

  it("names the Ask box's review ticket in Admin-Review, and keeps it out of the body", () => {
    const request = stepUpRequest({ ...fields, ask: "ticket-9" });
    expect(request.headers["Admin-Review"]).toBe("ticket-9");
    expect(JSON.stringify(request.body ?? "")).not.toContain("ticket-9");
  });

  it("ignores a non-string ask", () => {
    const request = stepUpRequest({ ...fields, ask: 5 });
    expect(request.headers["Admin-Review"]).toBeUndefined();
  });

  it("routes admin/stepUp through the exchange, and leaves unknown keys to the old route", async () => {
    const w = wire();
    expect(await sendOnV1("admin/stepUp", fields, w.send)).toBe(ok);
    expect(w.sent).toHaveLength(1);
    const w2 = wire();
    expect(sendOnV1("admin/stepUp", { ...fields, extra: 1 }, w2.send)).toBeNull();
    expect(w2.sent).toHaveLength(0);
  });
});
