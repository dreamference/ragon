import { describe, expect, it } from "vitest";
import type { RestRequest } from "./restRequest";
import { legacyConfirm, sendOnV1, withBools, withLegacyConfirm, type AdminAnswer } from "./v1Send";

const node = "node-a";
const ok: AdminAnswer = { status: 200, body: { ok: true, result: {} } };

function exchange(...answers: AdminAnswer[]) {
  const sent: RestRequest[] = [];
  return {
    sent,
    send: async (request: RestRequest) => {
      sent.push(request);
      return answers[sent.length - 1] ?? ok;
    },
  };
}

const run = (action: string, inputs: Record<string, unknown> = {}, extra = {}) =>
  ({ action, node, inputs, nonce: "n1", ...extra });

describe("sendOnV1", () => {
  it("sends a change to its own route with the request id and proof", async () => {
    const wire = exchange();
    await sendOnV1("admin/run", run("server.start", {}, { stepUp: "s1" }), wire.send);
    expect(wire.sent[0].url).toBe("/api/admin/v1/nodes/node-a/server:start");
    expect(wire.sent[0].headers["Idempotency-Key"]).toBe("n1");
    expect(wire.sent[0].headers["Admin-Step-Up"]).toBe("s1");
  });

  it("confirms only what is destructive for these inputs", async () => {
    const confirmed = async (action: string, inputs: Record<string, unknown>) => {
      const wire = exchange();
      await sendOnV1("admin/run", run(action, inputs), wire.send);
      return JSON.parse(wire.sent[0].body!).confirm;
    };
    expect(await confirmed("node.remove", { name: "other", wipe: false })).toEqual({
      action: "node.remove", nodeId: node, target: "other",
    });
    // A rollback to a kept version is about the node in the path; the older restore is not destructive.
    expect(await confirmed("update.rollback", { nodes: [node], installed: "b", previous: "a" })).toEqual({
      action: "update.rollback", nodeId: node, target: node,
    });
    expect(await confirmed("update.rollback", { nodes: [node] })).toBeUndefined();
    expect((await confirmed("node.power-cycle", { name: "other", force: true })).target).toBe("other");
    expect(await confirmed("node.power-cycle", { name: "other", force: false })).toBeUndefined();
  });

  it("turns v1's step-up refusal into the one the page asks a password for", async () => {
    const refusal = { status: 428, body: { error: { code: "step_up_required" } } };
    const risky = exchange(refusal);
    expect(await sendOnV1("admin/run", run("server.stop"), risky.send)).toEqual({
      status: 428, body: { stepUp: "required", risk: "risky" },
    });
    const danger = exchange(refusal);
    const answer = await sendOnV1("admin/run", run("node.remove", { name: "o" }), danger.send);
    expect(answer!.body).toEqual({ stepUp: "required", risk: "danger" });
  });

  it("passes any other refusal through, and asks nowhere else", async () => {
    const wire = exchange({ status: 403, body: { error: { code: "key_refused" } } });
    const answer = await sendOnV1("admin/run", run("server.stop"), wire.send);
    expect(answer!.status).toBe(403);
    expect(wire.sent).toHaveLength(1);
  });

  it("mints a scoped Admin key over v1 with confirmation and proof", async () => {
    const once = { key: "sample" };
    const wire = exchange({ status: 200, body: { summary: "created", once } });
    const inputs = { name: "audit", scope: "read", actions: ["cert.list"], expires: "7d" };
    const answer = await sendOnV1("admin/run", run("admin.key.mint", inputs, { stepUp: "s1" }), wire.send);
    expect(wire.sent).toHaveLength(1);
    expect(wire.sent[0]).toMatchObject({
      method: "POST",
      url: "/api/admin/v1/nodes/node-a/admin-keys:mint",
      headers: { "Admin-Step-Up": "s1", "Idempotency-Key": "n1" },
    });
    expect(JSON.parse(wire.sent[0].body!)).toEqual({
      ...inputs, confirm: { action: "admin.key.mint", nodeId: node, target: inputs.name },
    });
    expect(answer).toEqual({ status: 200, body: { ok: true, result: { summary: "created", once } } });
  });

  it("leaves what v1 cannot take to the old route", () => {
    const wire = exchange();
    expect(sendOnV1("admin/run", run("admin.key.mint"), wire.send)).toBeNull();
    expect(sendOnV1("admin/run", run("fleet.run"), wire.send)).toBeNull();
    expect(sendOnV1("admin/run", run("server.stop", {}, { ask: "t" }), wire.send)).toBeNull();
    expect(sendOnV1("admin/run", run("no.such"), wire.send)).toBeNull();
    expect(sendOnV1("admin/nodes", {}, wire.send)).toBeNull();
    expect(sendOnV1("admin/jobs", {}, wire.send)).toBeNull();
    expect(wire.sent).toHaveLength(0);
  });

  it("reads every page of a pick list", async () => {
    const wire = exchange(
      { status: 200, body: { items: [{ id: "a", label: "a" }], nextPageToken: "1.2.f" } },
      { status: 200, body: { items: [{ id: "b", label: "b" }], nextPageToken: null } },
    );
    const answer = await sendOnV1("admin/pick", { node, list: "node.list" }, wire.send);
    expect(answer).toEqual({ status: 200, body: { items: ["a", "b"] } });
    expect(wire.sent.map(request => request.url)).toEqual([
      "/api/admin/v1/nodes/node-a/choices/node.list?pageSize=200",
      "/api/admin/v1/nodes/node-a/choices/node.list?pageSize=200&pageToken=1.2.f",
    ]);
  });

  it("asks for a step-up proof on v1", async () => {
    const wire = exchange({ status: 200, body: { token: "t" } });
    const fields = { action: "server.stop", node, inputsHash: "00", password: "p" };
    await sendOnV1("admin/stepUp", fields, wire.send);
    expect(wire.sent[0].url).toBe("/api/admin/v1/session/step-ups");
    expect(JSON.parse(wire.sent[0].body!)).toEqual(fields);
  });
});

describe("what stays on the old route", () => {
  const refused = (action: string, inputs: Record<string, unknown> = {}) =>
    sendOnV1("admin/run", run(action, inputs), exchange().send);

  it("keeps the actions v1 cannot yet answer as the page needs", () => {
    for (const action of ["fleet.run", "admin.key.mint", "signal.pair-code", "chat.pair-code", "desktop.install"]) {
      expect(refused(action), action).toBeNull();
    }
    expect(refused("node.migrate", { secondary: ["b"] })).toBeNull();
  });

  it("sends a node-addressed action only when its node input is the path node", () => {
    expect(refused("services.restart", { node })).not.toBeNull();
    expect(refused("services.restart", { node: "other" })).toBeNull();
    expect(refused("services.restart")).toBeNull();
  });
});

describe("v1 success bodies", () => {
  const answered = async (action: string, body: unknown, status = 200) =>
    sendOnV1("admin/run", run(action), exchange({ status, body }).send);

  it("gives the page the old route's shape", async () => {
    const once = { key: "sample" };
    expect(await answered("node.enable", { id: "j1", state: "queued" }, 202))
      .toEqual({ status: 200, body: { ok: true, job: "j1" } });
    expect(await answered("node.user.invite", { summary: "done", changed: true, once }))
      .toEqual({ status: 200, body: { ok: true, result: { summary: "done", once } } });
    expect(await answered("server.start", { summary: "done", items: [] }))
      .toEqual({ status: 200, body: { ok: true, result: { summary: "done" } } });
  });

  it("fails a started job that names no id", async () => {
    expect(await answered("node.enable", { state: "queued" }, 202)).toEqual({ status: 502, body: null });
  });

  it("keeps the reason of a greyed answer", async () => {
    const body = { error: { code: "command_refused", message: "Not on this platform yet." } };
    expect(await answered("forge.on", body, 503)).toEqual({
      status: 200, body: { ok: false, result: { greyed: true, reason: "Not on this platform yet." } },
    });
    expect((await answered("forge.on", { error: { code: "unavailable" } }, 503))?.status).toBe(503);
  });

  it("leaves reshaped reads and backups on the old route", () => {
    for (const action of ["node.status", "node.user.list", "backup.now"]) {
      expect(sendOnV1("admin/run", run(action), exchange().send), action).toBeNull();
    }
  });
});

describe("withBools", () => {
  it("fills the booleans the action knows and keeps the given ones", () => {
    expect(withBools("node.remove", { name: "x" })).toEqual({ name: "x", wipe: false });
    expect(withBools("node.remove", { name: "x", wipe: true })).toEqual({ name: "x", wipe: true });
    expect(withBools("no.such", { a: 1 })).toEqual({ a: 1 });
  });
});

describe("legacyConfirm", () => {
  it("names the target of a destructive message that stays on the old route", () => {
    expect(legacyConfirm(run("admin.key.mint", { name: "ops" }))).toEqual({ action: "admin.key.mint", nodeId: node, target: "ops" });
    expect(legacyConfirm(run("backup.restore", { backup: "b1" }))).toEqual({ action: "backup.restore", nodeId: node, target: "b1" });
    expect(legacyConfirm(run("node.migrate", { secondary: ["c", "b"] }))).toEqual({ action: "node.migrate", nodeId: node, target: "b,c" });
  });

  it("sends the node confirm on pair-code messages that the primary may promote to danger", () => {
    for (const action of ["signal.pair-code", "chat.pair-code"]) {
      const msg = run(action, { user: "boss", ttl: "1h" });
      expect(legacyConfirm(msg)).toEqual({ action, nodeId: node, target: node });
      expect(withLegacyConfirm(msg)).toEqual({ ...msg, confirm: { action, nodeId: node, target: node } });
    }
  });

  it("adds nothing to a safe message, an unknown one or one that has its own confirm", () => {
    expect(legacyConfirm(run("server.start"))).toBeUndefined();
    expect(legacyConfirm(run("no.such"))).toBeUndefined();
    expect(legacyConfirm(run("admin.key.mint", { name: "ops" }, { confirm: "phrase" }))).toBeUndefined();
    const safe = run("server.start");
    expect(withLegacyConfirm(safe)).toBe(safe);
  });
});
