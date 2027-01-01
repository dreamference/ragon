// The Admin forwarder (row A24): a message the catalogue does not list never reaches the transport; one it
// lists goes to the route with the token and the pin; the pin is compared before a byte is written.
import { execFileSync, spawnSync } from "node:child_process";
import { createPrivateKey } from "node:crypto";
import fs from "node:fs";
import https from "node:https";
import os from "node:os";
import path from "node:path";
import type { AddressInfo } from "node:net";
import tls from "node:tls";
import { describe, expect, it, vi } from "vitest";

import { AdminRefusal } from "../../shared/policy";
import { AdminSession } from "./admin-connection";
import { AdminForwarder, pinnedHttps, type AdminRequest, type AdminTarget, type AdminTransport } from "./admin-forward";
import { sha256Of, writeSignIn } from "./test-sign-in";

const NODE = "223e4567-e89b-42d3-a456-426614174111";
const TARGET: AdminTarget = { url: "https://primary.example:3100", nodeId: NODE, token: "TOKEN.SECRET.PART" };
const CA = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
const NONCE = "123e4567-e89b-42d3-a456-426614174000";

function recorder(status = 200, body = "{}", headers?: Record<string, string>) {
  const seen: AdminRequest[] = [];
  const transport = async (request: AdminRequest) => {
    seen.push(request);
    return { status, body, ...(headers && { headers }) };
  };
  return { seen, forwarder: new AdminForwarder(async () => TARGET, transport, async () => CA) };
}

// The list a picker request asks for, on v1's path or the old route's query.
const listOf = (address: string) => {
  const url = new URL(address);
  return /\/choices\/([^/]+)$/.exec(url.pathname)?.[1] ?? url.searchParams.get("list");
};

const hasOpenssl = spawnSync("openssl", ["version"], { stdio: "ignore" }).status === 0;
const itWithOpenssl = hasOpenssl ? it : it.skip;

describe("the forwarder checks in the main process", () => {
  it("refuses an unlisted message type before anything is sent", async () => {
    const { seen, forwarder } = recorder();
    for (const message of [{ type: "admin/shell", cmd: "id" }, { type: "thread/start" }, { type: "admin/" }, "admin/run", null, {}]) {
      await expect(forwarder.forward(message)).rejects.toBeInstanceOf(AdminRefusal);
    }
    expect(seen).toEqual([]);
  });

  it("refuses an unlisted action and an input the action does not take", async () => {
    const { seen, forwarder } = recorder();
    const base = { type: "admin/run", node: NODE, nonce: NONCE };
    await expect(forwarder.forward({ ...base, action: "root.shell", inputs: {} })).rejects.toBeInstanceOf(AdminRefusal);
    await expect(forwarder.forward({ ...base, action: "node.power-config.show", inputs: { extra: "x" } })).rejects.toBeInstanceOf(AdminRefusal);
    await expect(forwarder.forward({ ...base, action: "node.power-config.show", inputs: {}, extra: 1 })).rejects.toBeInstanceOf(AdminRefusal);
    expect(seen).toEqual([]);
  });

  it("forwards a read as a GET with the token, the origin and no body", async () => {
    const { seen, forwarder } = recorder(200, '{"nodes":[]}');
    const answer = await forwarder.forward({ type: "admin/nodes" });
    expect(answer).toEqual({ status: 200, body: { nodes: [] } });
    expect(seen).toHaveLength(1);
    expect(seen[0].method).toBe("GET");
    expect(seen[0].url).toBe("https://primary.example:3100/api/admin/nodes");
    expect(seen[0].ca).toBe(CA);
    expect(seen[0].headers.Authorization).toBe(`Bearer ${TARGET.token}`);
    expect(seen[0].headers.Origin).toBe("app://-");
    expect(seen[0].body).toBeNull();
  });

  it("forwards a run as a JSON POST without the message type, and gives the page a 428 as an answer", async () => {
    const { seen, forwarder } = recorder(428, '{"stepUp":"required","risk":"danger"}');
    const message = { type: "admin/run", node: NODE, action: "node.power-config.show", inputs: {}, nonce: NONCE };
    const answer = await forwarder.forward(message);
    expect(answer.status).toBe(428);
    expect(seen[0].method).toBe("POST");
    expect(seen[0].url).toBe("https://primary.example:3100/api/admin/run");
    expect(seen[0].headers["Content-Type"]).toBe("application/json");
    expect(JSON.parse(seen[0].body ?? "")).toEqual({ node: NODE, action: "node.power-config.show", inputs: {}, nonce: NONCE });
  });

  it("sends the node name typed to switch the air gap off, inside the confirmation", async () => {
    const { seen, forwarder } = recorder();
    await forwarder.forward({ type: "admin/run", node: NODE, action: "airgap.set", inputs: { level: "off" }, nonce: NONCE, stepUp: "step-tok", nodeName: "studio" });
    expect(seen[0].url).toBe("https://primary.example:3100/api/admin/run");
    expect(JSON.parse(seen[0].body ?? "")).toEqual({
      node: NODE, action: "airgap.set", inputs: { level: "off" }, nonce: NONCE, stepUp: "step-tok",
      confirm: { action: "airgap.set", nodeId: NODE, target: NODE, nodeName: "studio" },
    });
  });

  it("reads the primary's pairing queue on v1 and sends only the request ID to approve", async () => {
    const { seen, forwarder } = recorder();
    const id = "a".repeat(32);
    await forwarder.forward({ type: "admin/v1/pairingRequests", node: NODE });
    await forwarder.forward({ type: "admin/v1/approvePairing", node: NODE, id });
    expect(seen).toHaveLength(2);
    expect(seen[0]).toMatchObject({
      url: `https://primary.example:3100/api/admin/v1/nodes/${NODE}/pairing-requests`, method: "GET", ca: CA, body: null,
    });
    expect(seen[1]).toMatchObject({
      url: `https://primary.example:3100/api/admin/v1/nodes/${NODE}/pairing-requests/${id}:approve`, method: "POST", ca: CA,
      body: "{}", headers: { Origin: "app://-", Authorization: `Bearer ${TARGET.token}` },
    });
    await expect(forwarder.forward({ type: "admin/v1/approvePairing", node: NODE, id, code: "ABCD" })).rejects.toBeInstanceOf(AdminRefusal);
    await expect(forwarder.forward({ type: "admin/v1/approvePairing", node: NODE })).rejects.toBeInstanceOf(AdminRefusal);
    expect(seen).toHaveLength(2);
  });

  it("passes the pairing refusal of a primary to the page as its status", async () => {
    const off = { error: { code: "unknown_url" } };
    const { forwarder } = recorder(404, JSON.stringify(off));
    await expect(forwarder.forward({ type: "admin/v1/pairingRequests", node: NODE })).resolves.toEqual({ status: 404, body: off });
  });

  it("sends a GET message's fields in the query", async () => {
    const { seen, forwarder } = recorder();
    await forwarder.forward({ type: "admin/audit", days: 7 });
    expect(seen[0].url).toBe("https://primary.example:3100/api/admin/audit?days=7");
  });

  it("forwards a page of the message log as a GET with its cursor, and refuses one the policy does not allow", async () => {
    const { seen, forwarder } = recorder();
    await forwarder.forward({ type: "admin/v1/messageLog", node: NODE, after: 4096, limit: 50 });
    expect(seen[0]).toMatchObject({ method: "GET", url: `https://primary.example:3100/api/admin/v1/nodes/${NODE}/message-log?after=4096&limit=50`, body: null });
    for (const bad of [{ limit: 201 }, { limit: 0 }, { after: -1 }, { after: 1.5 }, { chat: "wechat:u" }]) {
      await expect(forwarder.forward({ type: "admin/v1/messageLog", node: NODE, ...bad })).rejects.toThrow();
    }
    expect(seen).toHaveLength(1);
  });

  it("lists a node's operations and cancels one on the v1 routes, the cancel with its request key", async () => {
    const { seen, forwarder } = recorder();
    await forwarder.forward({ type: "admin/v1/operations", node: NODE });
    await forwarder.forward({ type: "admin/v1/operations", node: NODE, state: "running", pageToken: "more" });
    await forwarder.forward({ type: "admin/v1/cancel", node: NODE, job: "0123456789abcdef", nonce: NONCE });
    expect(seen.map(request => [request.method, request.url])).toEqual([
      ["GET", `https://primary.example:3100/api/admin/v1/nodes/${NODE}/operations?pageSize=200`],
      ["GET", `https://primary.example:3100/api/admin/v1/nodes/${NODE}/operations?pageSize=200&state=running&pageToken=more`],
      ["POST", `https://primary.example:3100/api/admin/v1/nodes/${NODE}/operations/0123456789abcdef:cancel`],
    ]);
    expect(seen[2].headers["Idempotency-Key"]).toBe(NONCE);
    expect(seen[2].body).toBe("{}");
    await expect(forwarder.forward({ type: "admin/v1/cancel", node: NODE, job: "0123456789abcdef" })).rejects.toThrow();
  });

  it("reads an operation's log on the v1 route, from the last line held", async () => {
    const { seen, forwarder } = recorder();
    await forwarder.forward({ type: "admin/v1/operationLog", node: NODE, job: "0123456789abcdef" });
    await forwarder.forward({ type: "admin/v1/operationLog", node: NODE, job: "0123456789abcdef", after: "200" });
    expect(seen.map(request => [request.method, request.url])).toEqual([
      ["GET", `https://primary.example:3100/api/admin/v1/nodes/${NODE}/operations/0123456789abcdef/log?pageSize=200`],
      ["GET", `https://primary.example:3100/api/admin/v1/nodes/${NODE}/operations/0123456789abcdef/log?pageSize=200&after=200`],
    ]);
  });

  it("reads the primary's traces and one trace on the v1 routes, and no other name", async () => {
    const { seen, forwarder } = recorder();
    const id = "0af7651916cd43dd8448eb211c80319c";
    await forwarder.forward({ type: "admin/v1/traces", node: NODE, days: 7 });
    await forwarder.forward({ type: "admin/v1/trace", node: NODE, trace: id });
    expect(seen.map(request => [request.method, request.url, request.body])).toEqual([
      ["GET", `https://primary.example:3100/api/admin/v1/nodes/${NODE}/traces?days=7`, null],
      ["GET", `https://primary.example:3100/api/admin/v1/nodes/${NODE}/traces/${id}`, null],
    ]);
    for (const trace of ["../counters", "", 7]) await expect(forwarder.forward({ type: "admin/v1/trace", node: NODE, trace })).rejects.toThrow();
    await expect(forwarder.forward({ type: "admin/v1/traces", node: NODE, days: 15 })).rejects.toThrow();
  });

  it("forwards the review id of an Ask card dismissed before its ticket", async () => {
    const { seen, forwarder } = recorder();
    await forwarder.forward({ type: "admin/v1/askCancel", review: "rv-0123456789abcdef" });
    expect(seen.map(request => [request.method, request.url])).toEqual([["POST", "https://primary.example:3100/api/admin/v1/assistant/reviews:cancel"]]);
    expect(JSON.parse(seen[0].body ?? "")).toEqual({ review: "rv-0123456789abcdef" });
  });

  it("forwards the Ask box's review, cancel, step-up and confirmed named v1 action, and refuses a proposal naming its own risk", async () => {
    const { seen, forwarder } = recorder();
    const ticket = "7a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
    const proposal = { node: NODE, action: "node.disable", inputs: {}, words: "Disable this node." };
    await forwarder.forward({ type: "admin/v1/askReview", ...proposal });
    await forwarder.forward({ type: "admin/v1/askCancel", ticket });
    await forwarder.forward({ type: "admin/stepUp", node: NODE, action: "node.disable", inputsHash: "a".repeat(64), password: "pw", ask: ticket });
    await forwarder.forward({ type: "admin/run", node: NODE, action: "node.disable", inputs: {}, nonce: NONCE, ask: ticket, confirm: "studio", stepUp: "step-tok" });
    await forwarder.forward({ type: "admin/run", node: NODE, action: "dashboard.summary", inputs: {}, nonce: NONCE, ask: ticket });
    expect(seen.map(request => [request.method, request.url])).toEqual([
      ["POST", "https://primary.example:3100/api/admin/v1/assistant/reviews"],
      ["POST", "https://primary.example:3100/api/admin/v1/assistant/reviews:cancel"],
      ["POST", "https://primary.example:3100/api/admin/v1/session/step-ups"],
      ["POST", `https://primary.example:3100/api/admin/v1/nodes/${NODE}/membership:disable`],
      ["GET", `https://primary.example:3100/api/admin/v1/nodes/${NODE}/summary`],
    ]);
    expect(JSON.parse(seen[0].body ?? "")).toEqual(proposal);
    // The step-up names the review it confirms in the header, so the node audits it as the box's.
    expect(seen[2].headers["Admin-Review"]).toBe(ticket);
    expect(JSON.parse(seen[2].body ?? "")).toEqual({ node: NODE, action: "node.disable", inputsHash: "a".repeat(64), password: "pw" });
    expect(seen[3].headers["Admin-Review"]).toBe(ticket);
    expect(seen[3].headers["Idempotency-Key"]).toBe(NONCE);
    expect(seen[3].headers["Admin-Step-Up"]).toBe("step-tok");
    expect(JSON.parse(seen[3].body ?? "")).toEqual({
      confirmPhrase: "studio",
      confirm: { action: "node.disable", nodeId: NODE, target: NODE },
    });
    expect(seen[4].headers["Admin-Review"]).toBe(ticket);
    expect(seen[4].body).toBeNull();
    for (const extra of [{ risk: "read" }, { confirm: "studio" }, { stepUp: "good" }]) {
      await expect(forwarder.forward({ type: "admin/v1/askReview", ...proposal, ...extra })).rejects.toBeInstanceOf(AdminRefusal);
    }
    await expect(forwarder.forward({ type: "admin/run", node: NODE, action: "node.disable", inputs: {}, nonce: NONCE, ask: "not-a-ticket" })).rejects.toBeInstanceOf(AdminRefusal);
    expect(seen).toHaveLength(5);
  });

  it("forwards the review id or the spent ticket an Ask card names, and refuses one that is not an id", async () => {
    const { seen, forwarder } = recorder();
    const proposal = { node: NODE, action: "node.user.restore", inputs: { name: "ana" }, words: "Undo that." };
    const review = { ...proposal, review: "rv-0123456789abcdef" };
    const undo = { ...proposal, undo: "7a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d" };
    await forwarder.forward({ type: "admin/v1/askReview", ...review });
    await forwarder.forward({ type: "admin/v1/askReview", ...undo });
    expect(seen.map(request => JSON.parse(request.body ?? ""))).toEqual([review, undo]);
    await expect(forwarder.forward({ type: "admin/v1/askReview", ...proposal, undo: "not-a-ticket" })).rejects.toBeInstanceOf(AdminRefusal);
    expect(seen).toHaveLength(2);
  });

  it("forwards the Ask box's questions and reference reads on their v1 routes, with Retry-After in whole seconds", async () => {
    const { seen, forwarder } = recorder(503, '{"error":{"code":"model_busy"}}', { "retry-after": "7" });
    const question = { node: NODE, page: "accounts", focus: "node.user.invite", question: "What does this do?" };
    expect(await forwarder.forward({ type: "admin/v1/askAdmin", ...question }))
      .toEqual({ status: 503, body: { error: { code: "model_busy" } }, retryAfter: 7 });
    expect(await forwarder.forward({ type: "admin/v1/adminReference", pageSize: 200, pageToken: "p2" })).toMatchObject({ retryAfter: 7 });
    expect(seen.map(request => [request.method, request.url])).toEqual([
      ["POST", "https://primary.example:3100/api/admin/v1/assistant/answers"],
      ["GET", "https://primary.example:3100/api/admin/v1/assistant/reference?pageSize=200&pageToken=p2"],
    ]);
    expect(JSON.parse(seen[0].body ?? "")).toEqual(question);
    expect(seen[1].body).toBeNull();
    // Only the schema's fields go out: a history, facts or a leading dash is refused before anything is sent.
    for (const extra of [{ history: [] }, { facts: ["x"] }, { question: "--help" }]) {
      await expect(forwarder.forward({ type: "admin/v1/askAdmin", ...question, ...extra })).rejects.toBeInstanceOf(AdminRefusal);
    }
    expect(seen).toHaveLength(2);
    const dated = recorder(503, "{}", { "retry-after": "Wed, 21 Oct 2026 07:28:00 GMT" });
    expect(await dated.forwarder.forward({ type: "admin/v1/askAdmin", ...question })).not.toHaveProperty("retryAfter");
    const other = recorder(503, "{}", { "retry-after": "7" });
    expect(await other.forwarder.forward({ type: "admin/audit", days: 7 })).not.toHaveProperty("retryAfter");
  });

  it("is not connected without a target, and never sends plain HTTP", async () => {
    const none = new AdminForwarder(async () => null, async () => ({ status: 200, body: "{}" }), async () => CA);
    await expect(none.forward({ type: "admin/nodes" })).rejects.toThrow(/not connected/);
    const plain = new AdminForwarder(async () => ({ ...TARGET, url: "http://primary.example:3100" }), async () => ({ status: 200, body: "{}" }), async () => CA);
    await expect(plain.forward({ type: "admin/nodes" })).rejects.toThrow(/HTTPS/);
  });

  it("never puts the token in an error", async () => {
    const forwarder = new AdminForwarder(async () => TARGET, async () => { throw new Error("connect failed"); }, async () => CA);
    const error = await forwarder.forward({ type: "admin/nodes" }).catch((caught: Error) => caught);
    expect(String((error as Error).message)).not.toContain(TARGET.token);
  });

  it("binds node.user.keys picker items per selected node and refuses unpicked key selectors", async () => {
    const member = "323e4567-e89b-42d3-a456-426614174222";
    const keySelector = `${"a".repeat(32)}:${"b".repeat(32)}`;
    const seen: AdminRequest[] = [];
    const forwarder = new AdminForwarder(
      async () => TARGET,
      async (request) => {
        seen.push(request);
        if (listOf(request.url) === "node.user.list") return { status: 200, body: JSON.stringify({ items: [{ id: "ana" }] }) };
        if (listOf(request.url) === "node.user.keys") return { status: 200, body: JSON.stringify({ items: [{ id: keySelector }] }) };
        return { status: 200, body: JSON.stringify({ ok: true, result: { ok: true, summary: "Revoked", fields: { name: "work", last_use: null } } }) };
      },
      async () => CA,
    );
    await forwarder.forward({ type: "admin/pick", node: member, list: "node.user.list" });
    await forwarder.forward({ type: "admin/pick", node: member, list: "node.user.keys" });
    await expect(forwarder.forward({
      type: "admin/run",
      node: member,
      action: "node.user.stop",
      inputs: { name: "ana", key: `${"c".repeat(32)}:${"d".repeat(32)}` },
      nonce: NONCE,
    })).rejects.toBeInstanceOf(AdminRefusal);
    expect(seen).toHaveLength(2);

    const allowed = await forwarder.forward({
      type: "admin/run",
      node: member,
      action: "node.user.stop",
      inputs: { name: "ana", key: keySelector },
      nonce: NONCE,
    });
    expect(allowed.status).toBe(200);
    expect(seen).toHaveLength(3);
  });

  it("forwards selected-node Forge status, storage, on and off actions and rejects unknown Forge inputs", async () => {
    const member = "323e4567-e89b-42d3-a456-426614174222";
    const { seen, forwarder } = recorder();
    for (const action of ["forge.status", "forge.storage", "forge.on", "forge.off"]) {
      const reply = await forwarder.forward({
        type: "admin/run",
        node: member,
        action,
        inputs: {},
        nonce: NONCE,
      });
      expect(reply.status).toBe(200);
    }
    expect(seen).toHaveLength(4);
    await expect(forwarder.forward({
      type: "admin/run",
      node: member,
      action: "forge.status",
      inputs: { show: true },
      nonce: NONCE,
    })).rejects.toBeInstanceOf(AdminRefusal);
    expect(seen).toHaveLength(4);
  });

  it("forwards selected-node Developer actions and swe-bench picks while rejecting invalid surfaces and unlisted runs", async () => {
    const member = "323e4567-e89b-42d3-a456-426614174222";
    const seen: AdminRequest[] = [];
    const forwarder = new AdminForwarder(async () => TARGET, async request => {
      seen.push(request);
      if (listOf(request.url)) {
        return { status: 200, body: JSON.stringify({ items: [{ id: "nightly-run-1" }] }) };
      }
      return { status: 200, body: JSON.stringify({ ok: true }) };
    }, async () => CA);

    await forwarder.forward({ type: "admin/pick", node: member, list: "swe-bench.runs" });
    for (const [action, inputs] of [
      ["audit.egress", { surface: "web" }],
      ["codex.build", { force: true, noAudit: false }],
      ["desktop.build", {}],
      ["codex.test", { filter: "admin" }],
      ["swe-bench.eval", { run: "nightly-run-1", dropTestHunks: false, removeImages: false }],
    ] as const) {
      const reply = await forwarder.forward({
        type: "admin/run",
        node: member,
        action,
        inputs,
        nonce: NONCE,
      });
      expect(reply.status).toBe(200);
    }
    expect(seen).toHaveLength(6);

    await expect(forwarder.forward({
      type: "admin/run",
      node: member,
      action: "audit.egress",
      inputs: { surface: "unlisted" },
      nonce: NONCE,
    })).rejects.toBeInstanceOf(AdminRefusal);
    await expect(forwarder.forward({
      type: "admin/run",
      node: member,
      action: "swe-bench.eval",
      inputs: { run: "unlisted-run", dropTestHunks: false, removeImages: false },
      nonce: NONCE,
    })).rejects.toBeInstanceOf(AdminRefusal);
    expect(seen).toHaveLength(6);
  });
});

describe("what the forwarder sends on v1", () => {
  const run = { type: "admin/run", node: NODE, action: "server.start", inputs: {}, nonce: NONCE };

  it("sends a change to its route and gives the page the old route's shape", async () => {
    const { seen, forwarder } = recorder(202, JSON.stringify({ id: "j1", state: "queued" }));
    expect(await forwarder.forward(run)).toEqual({ status: 200, body: { ok: true, job: "j1" } });
    expect(seen[0].url).toBe(`https://primary.example:3100/api/admin/v1/nodes/${NODE}/server:start`);
    expect(seen[0].headers).toMatchObject({ Authorization: `Bearer ${TARGET.token}`, "Idempotency-Key": NONCE });
  });

  it("forwards a scoped Admin key mint over v1 with confirmation and proof", async () => {
    const once = { key: "sample" };
    const { seen, forwarder } = recorder(200, JSON.stringify({ summary: "created", once }));
    const inputs = { name: "audit", scope: "read", actions: ["cert.list"], expires: "7d" };
    expect(await forwarder.forward({ ...run, action: "admin.key.mint", inputs, stepUp: "step-tok" }))
      .toEqual({ status: 200, body: { ok: true, result: { summary: "created", once } } });
    expect(seen).toHaveLength(1);
    expect(seen[0]).toMatchObject({
      method: "POST",
      url: `https://primary.example:3100/api/admin/v1/nodes/${NODE}/admin-keys:mint`,
      headers: { "Admin-Step-Up": "step-tok", "Idempotency-Key": NONCE },
    });
    expect(JSON.parse(seen[0].body!)).toEqual({
      ...inputs, confirm: { action: "admin.key.mint", nodeId: NODE, target: inputs.name },
    });
  });

  it("gives the page a greyed answer's reason", async () => {
    const { forwarder } = recorder(503, JSON.stringify({ error: { code: "command_refused", message: "Not on this platform yet." } }));
    expect(await forwarder.forward(run)).toEqual({
      status: 200, body: { ok: false, result: { greyed: true, reason: "Not on this platform yet." } },
    });
  });

  const primary = (statuses: Record<string, number>) => {
    const seen: string[] = [];
    const forwarder = new AdminForwarder(async () => TARGET, async request => {
      const path = new URL(request.url).pathname;
      seen.push(path);
      const status = statuses[path] ?? 404;
      // What `ragon web` answers for a path it hides or does not have.
      return { status, body: status === 404 ? "Not found.\n" : "{}" };
    }, async () => CA);
    return { seen, forwarder };
  };

  it("says to update a primary without v1, and does not send the command to the old route", async () => {
    const { seen, forwarder } = primary({ "/api/admin/catalogue": 200 });
    await expect(forwarder.forward(run)).rejects.toThrow("Update the primary node");
    expect(seen).not.toContain("/api/admin/run");
  });

  it("passes on a 404 from a primary that has v1, or that admits nothing", async () => {
    for (const statuses of [{ "/api/admin/v1/session": 200 }, {}]) {
      const { forwarder } = primary(statuses as Record<string, number>);
      expect((await forwarder.forward(run)).status).toBe(404);
    }
  });
});

describe("the session and the trust root", () => {
  const username = "fixture-admin";
  const jwt = (aud: string, org = NODE) => `fixture.${Buffer.from(JSON.stringify({
    aud, sub: "fixture-user", preferred_username: username,
    "https://ragon.dev/auth": { org, sid: 1 },
    "https://api.openai.com/auth": { chatgpt_plan_type: "admin" },
  })).toString("base64url")}.fixture`;
  const identity = { type: "ragon", username, role: "admin", issuer: "https://primary.example:8000", nodeId: NODE };
  const server = { request: async () => ({ result: identity }) };

  const pinOf = (home: string, id = NODE) => path.join(home, "nodes", id, "ca.pem");
  function accountFixture() {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "admin-conn-"));
    writeSignIn(home, { primary: NODE, authority: CA, accessToken: jwt("ragon"), subject: "fixture-user" });
    fs.writeFileSync(path.join(home, "config.toml"), 'chatgpt_base_url = "https://primary.example:8000/backend-api/"');
    return { home, auth: fs.readFileSync(path.join(home, "auth.json"), "utf8") };
  }

  // #3814: "Admin could not connect to the primary" was all that was left of a sign-in that got no answer.
  it.each([
    ["a refused connection", () => { throw Object.assign(new Error("connect https://primary.example:3100 refused"), { code: "ECONNREFUSED" }); }, "ECONNREFUSED"],
    ["an error with no code of its own", () => { throw new Error("https://primary.example:3100 token=fixture"); }, "NO_ANSWER"],
    ["a code that is not a code", () => { throw Object.assign(new Error("x"), { code: "primary.example:3100" }); }, "NO_ANSWER"],
    ["a server error", () => ({ status: 503, body: "primary.example is restarting" }), "HTTP 503"],
    ["an answer with no Admin grant", () => ({ status: 200, body: JSON.stringify({ access_token: jwt("ragon") }) }), "NO_ADMIN_GRANT"],
    ["an answer that is not one", () => ({ status: 200, body: "<html>" }), "NO_ADMIN_GRANT"],
  ])("keeps the cause of a sign-in that did not connect: %s", async (_name, login, cause) => {
    const { home } = accountFixture();
    try {
      const session = new AdminSession(() => home, home, async (request) =>
        request.method === "GET" ? { status: 200, body: JSON.stringify({ password: true }) } : login());
      const asked = await session.state();
      if (!asked.wants) throw new Error("no password is asked for");
      expect(await session.adminSignIn("fixture-password", asked.binding)).toEqual({ ok: false, reason: "unreachable", cause });
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("names a refused connection by its code", async () => {
    const closed = https.createServer();
    await new Promise<void>((resolve) => closed.listen(0, "127.0.0.1", resolve));
    const { port } = closed.address() as AddressInfo;
    await new Promise((resolve) => closed.close(resolve));
    await expect(pinnedHttps({ url: `https://127.0.0.1:${port}/`, method: "GET", ca: tls.rootCertificates[0], node: NODE, headers: {}, body: null }))
      .rejects.toMatchObject({ code: "ECONNREFUSED" });
  });

  it("uses the replacement password to open the Admin session after app-server sign-in", async () => {
    const { home } = accountFixture();
    try {
      const request = vi.fn(server.request);
      const send = vi.fn(async (_request: AdminRequest) => ({
        status: 200, body: JSON.stringify({ access_token: jwt("ragon-web") }),
      }));
      const session = new AdminSession(() => home, home, send);
      expect(await session.signIn({ request }, "signIn", username, "fixture-temporary", "fixture-new"))
        .toMatchObject({ ok: true, username });
      expect(request).toHaveBeenCalledExactlyOnceWith("account/ragon/signIn", {
        mode: "signIn", username, password: "fixture-temporary", newPassword: "fixture-new",
      });
      expect(send).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
        url: "https://primary.example:3100/api/auth/login",
        body: JSON.stringify({ username, password: "fixture-new" }),
      }));
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("obtains the web grant in main after account sign-in and clears it on a primary change", async () => {
    const { home, auth } = accountFixture();
    try {
      const seen: AdminRequest[] = [];
      const token = jwt("ragon-web");
      const session = new AdminSession(() => home, home, async (request) => {
        seen.push(request);
        return { status: 200, body: JSON.stringify({ access_token: token }) };
      });
      expect(await session.target()).toBeNull();
      const result = await session.signIn(server, "signIn", username, "fixture-password");
      expect(result).toEqual({ ok: true, username, role: "admin", mustChangePassword: false });
      expect(seen).toHaveLength(1);
      expect(seen[0]).toMatchObject({
        method: "POST", url: "https://primary.example:3100/api/auth/login", ca: CA,
        headers: { Origin: "https://primary.example:3100" }, body: JSON.stringify({ username, password: "fixture-password" }),
      });
      expect(await session.target()).toEqual({ ...TARGET, token });
      expect(fs.readFileSync(path.join(home, "auth.json"), "utf8")).toBe(auth);
      const rejected = { request: async () => ({ error: { code: -32001, message: "Invalid credentials" } }) };
      expect(await session.signIn(rejected, "signIn", username, "fixture-password")).toMatchObject({ ok: false });
      expect(await session.target()).toEqual({ ...TARGET, token });
      expect(seen).toHaveLength(1);
      const record = fs.readFileSync(path.join(home, "primary.json"), "utf8");
      fs.writeFileSync(path.join(home, "primary.json"), record.replace(NODE, "other-primary"));
      expect(await session.target()).toBeNull();
      fs.writeFileSync(path.join(home, "primary.json"), record);
      expect(await session.target()).toBeNull();
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("sends no password when config, sign-in and pin all name another node", async () => {
    const { home } = accountFixture();
    try {
      const other = "other-primary";
      fs.writeFileSync(path.join(home, "config.toml"), 'chatgpt_base_url = "https://other.example:8000/backend-api/"');
      writeSignIn(home, { primary: other, authority: CA, accessToken: jwt("ragon", other), subject: "fixture-user" });

      const transport = vi.fn<AdminTransport>();
      const session = new AdminSession(() => home, home, transport);
      expect(await session.signIn(server, "signIn", username, "fixture-password")).toMatchObject({ ok: true });
      expect(transport).not.toHaveBeenCalled();
      expect(await session.target()).toBeNull();
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it.each([
    ["legacy sign-in", { issuer: undefined, nodeId: undefined }, NODE],
    ["missing verified node id", { nodeId: null }, NODE],
    ["issuer mismatch", { issuer: "https://other.example:8000" }, NODE],
    ["node id mismatch", { nodeId: "other-primary" }, NODE],
    ["token org mismatch", {}, "other-primary"],
  ] as const)("keeps ordinary sign-in and withholds the Admin grant for %s", async (_case, fields, org) => {
    const { home } = accountFixture();
    try {
      writeSignIn(home, { primary: NODE, authority: CA, accessToken: jwt("ragon", org), subject: "fixture-user" });
      const transport = vi.fn<AdminTransport>();
      const session = new AdminSession(() => home, home, transport);
      const request = async () => ({ result: { ...identity, ...fields } });
      expect(await session.signIn({ request }, "signIn", username, "fixture-password")).toMatchObject({ ok: true, username });
      expect(transport).not.toHaveBeenCalled();
      expect(await session.target()).toBeNull();
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("does not grant a non-admin account, and uses the local CA for a loopback gate", async () => {
    const { home } = accountFixture();
    try {
      const seen: AdminRequest[] = [];
      const session = new AdminSession(() => home, home, async (request) => {
        seen.push(request);
        return { status: 200, body: JSON.stringify({ access_token: jwt("ragon-web") }) };
      });
      const member = { request: async () => ({ result: { ...identity, role: "user" } }) };
      await session.signIn(member, "signIn", username, "fixture-password");
      expect(seen).toEqual([]);

      fs.rmSync(pinOf(home));
      const tls = path.join(home, ".local", "share", "dreamference", "tls");
      fs.mkdirSync(tls, { recursive: true });
      fs.writeFileSync(path.join(tls, "ca.pem"), CA);
      await session.signIn(server, "signIn", username, "fixture-password");
      expect(seen).toEqual([]);

      fs.writeFileSync(path.join(home, "config.toml"), 'chatgpt_base_url = "http://localhost:8000/backend-api/"');
      const local = { request: async () => ({ result: { ...identity, issuer: "http://localhost:8000" } }) };
      await session.signIn(local, "signIn", username, "fixture-password");
      expect(seen).toHaveLength(1);
      expect(seen[0]).toMatchObject({ url: "https://localhost:3100/api/auth/login", ca: CA });
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("refuses a launcher-audience grant and discards an Admin grant that arrives after sign-out", async () => {
    const { home } = accountFixture();
    try {
      const ordinary = new AdminSession(() => home, home, async () => ({
        status: 200, body: JSON.stringify({ access_token: jwt("ragon") }),
      }));
      await ordinary.signIn(server, "signIn", username, "fixture-password");
      expect(await ordinary.target()).toBeNull();

      const session = new AdminSession(() => home, home, async () => {
        session.clear();
        return { status: 200, body: JSON.stringify({ access_token: jwt("ragon-web") }) };
      });
      await session.signIn(server, "signIn", username, "fixture-password");
      expect(await session.target()).toBeNull();
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  const METHODS = { password: true, company: null, available: true };
  /** The node's answer about the account's sign-in, then `reply` to the password; `sent` holds the password requests. */
  function node(reply: { status: number; body: string; headers?: Record<string, string> }, methods: unknown = METHODS) {
    const sent: AdminRequest[] = [];
    const transport: AdminTransport = async (request) => {
      if (request.method === "GET") return { status: 200, body: JSON.stringify(methods) };
      sent.push(request);
      return reply;
    };
    return { sent, transport };
  }
  const granted = { status: 200, body: JSON.stringify({ access_token: jwt("ragon-web") }) };
  const bindingOf = async (session: AdminSession) => {
    const state = await session.state();
    return state.wants ? state.binding : "";
  };
  /** The password typed at once for what Admin asked about. */
  const answer = async (session: AdminSession) => session.adminSignIn("fixture-password", await bindingOf(session));

  it("asks for the password once when the app holds the account but no Admin grant, and keeps the grant in memory only", async () => {
    const { home, auth } = accountFixture();
    try {
      const { sent, transport } = node(granted);
      const files = () => fs.readdirSync(home, { recursive: true }).sort();
      const before = files();
      const session = new AdminSession(() => home, home, transport);
      expect(await session.state()).toEqual({ wants: "password", binding: expect.stringMatching(/^[0-9a-f]{64}$/), account: username, node: "primary.example" });
      expect(await answer(session)).toEqual({ ok: true });
      expect(sent).toHaveLength(1);
      expect(sent[0]).toMatchObject({
        method: "POST", url: "https://primary.example:3100/api/auth/login", ca: CA,
        headers: { Origin: "https://primary.example:3100" }, body: JSON.stringify({ username, password: "fixture-password" }),
      });
      expect(await session.target()).toEqual({ ...TARGET, token: jwt("ragon-web") });
      expect(await session.state()).toEqual({ wants: null });
      expect(files()).toEqual(before);
      expect(fs.readFileSync(path.join(home, "auth.json"), "utf8")).toBe(auth);
      session.clear();
      expect(await session.target()).toBeNull();
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  // Tracker #2430. A primary shows its machine's own authority at the page and the model port, and the
  // cluster's at its door. The record names both; each is taken from wherever the launcher keeps it.
  const MACHINE = CA.replace("AAAA", "MMMM");
  const DOOR = CA.replace("AAAA", "DDDD");
  it.each([
    ["first met at its door, used there", "https://primary.example", [CA, MACHINE], { "machine-ca.pem": MACHINE }, CA, MACHINE],
    ["first met at its door, used at its model port", "https://primary.example:8000", [CA, MACHINE], { "machine-ca.pem": MACHINE }, MACHINE, MACHINE],
    ["first met at its model port, used at its door", "https://primary.example", [DOOR, CA], { "door-ca.pem": DOOR }, DOOR, CA],
    ["used over the VPN", "https://ragon-1.netbird.selfhosted", [CA, MACHINE], { "machine-ca.pem": MACHINE }, MACHINE, MACHINE],
    ["with one authority", "https://primary.example", [CA], {}, CA, CA],
  ])("asks a primary %s, by the authority each port shows", async (_case, gate, [authority, machine], kept, atGate, atPage) => {
    const { home } = accountFixture();
    try {
      fs.writeFileSync(path.join(home, "config.toml"), `chatgpt_base_url = "${gate}/backend-api/"`);
      fs.writeFileSync(path.join(home, "primary.json"), JSON.stringify({
        ...JSON.parse(fs.readFileSync(path.join(home, "primary.json"), "utf8")),
        authority_sha256: sha256Of(authority), ...(machine && { machine_sha256: sha256Of(machine) }),
      }));
      for (const [file, pem] of Object.entries(kept)) fs.writeFileSync(path.join(home, "nodes", NODE, file), pem);
      const seen: [string, string | null][] = [];
      const { transport } = node(granted);
      const session = new AdminSession(() => home, home, (request) => {
        seen.push([request.method, request.ca]);
        return transport(request);
      });
      expect(await answer(session)).toEqual({ ok: true });
      expect(seen).toEqual([["GET", atGate], ["POST", atPage]]);
      expect(await session.caFor(NODE)).toBe(atPage);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("asks nobody when no kept certificate is the one of the record", async () => {
    const { home } = accountFixture();
    try {
      for (const file of ["ca.pem", "machine-ca.pem", "door-ca.pem"]) fs.writeFileSync(path.join(home, "nodes", NODE, file), MACHINE);
      const transport = vi.fn<AdminTransport>();
      const session = new AdminSession(() => home, home, transport);
      expect(await session.state()).toEqual({ wants: null });
      expect(await session.signIn(server, "signIn", username, "fixture-password")).toMatchObject({ ok: true });
      expect(transport).not.toHaveBeenCalled();
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  itWithOpenssl("signs in at the primary without slow RSA fixture keys (bug #5122)", () => primaryAtDoor("its own machine"));
  itWithOpenssl("withholds the password from a stranger at a primary's door", () => primaryAtDoor("a stranger"));

  async function primaryAtDoor(who: "its own machine" | "a stranger") {
    const { home } = accountFixture();
    const dir = path.join(home, "tls");
    fs.mkdirSync(dir);
    const openssl = (...args: string[]) => execFileSync("openssl", args, { cwd: dir, stdio: "ignore" });
    openssl("ecparam", "-name", "prime256v1", "-out", "fixture-curve.pem");
    for (const name of ["cluster", "machine", "stranger"]) {
      openssl("req", "-x509", "-sha256", "-newkey", "ec:fixture-curve.pem", "-nodes", "-days", "1", "-subj", `/CN=${name}`, "-keyout", `${name}.key`, "-out", `${name}.pem`);
    }
    const signer = who === "a stranger" ? "stranger" : "machine";
    fs.writeFileSync(path.join(dir, "ext"), "subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\n");
    openssl("req", "-new", "-sha256", "-newkey", "ec:fixture-curve.pem", "-nodes", "-subj", "/CN=page", "-keyout", "page.key", "-out", "page.csr");
    openssl("x509", "-req", "-sha256", "-in", "page.csr", "-CA", `${signer}.pem`, "-CAkey", `${signer}.key`, "-CAcreateserial", "-days", "1", "-extfile", "ext", "-out", "page.pem");
    const asked: string[] = [];
    const read = (file: string) => fs.readFileSync(path.join(dir, file));
    const primary = https.createServer({ key: read("page.key"), cert: read("page.pem") }, (req, res) => {
      asked.push(req.url ?? "");
      res.end(granted.body);
    });
    try {
      await new Promise<void>((resolve) => primary.listen(0, "localhost", resolve));
      const port = String((primary.address() as AddressInfo).port);
      vi.stubEnv("RAGON_E2E_ADMIN_WEB_PORT", port);
      vi.resetModules();
      const fresh = await import("./admin-connection");
      fs.writeFileSync(path.join(home, "config.toml"), 'chatgpt_base_url = "https://localhost/backend-api/"');
      writeSignIn(home, {
        primary: NODE, authority: read("cluster.pem").toString(), machine: read("machine.pem").toString(), accessToken: jwt("ragon"), subject: "fixture-user",
      });
      const session = new fresh.AdminSession(() => home, home);
      const atDoor = { request: async () => ({ result: { ...identity, issuer: "https://localhost" } }) };
      await session.signIn(atDoor, "signIn", username, "fixture-password");
      const own = who === "its own machine";
      expect(asked).toEqual(own ? ["/api/auth/login"] : []);
      expect((await session.target())?.url ?? null).toBe(own ? `https://localhost:${port}` : null);
      if (own) {
        // Check the cause of the timeout without making the test depend on host load.
        const algorithms = ["cluster", "machine", "stranger", "page"].map(name => createPrivateKey(read(`${name}.key`)).asymmetricKeyType);
        expect(algorithms).toEqual(["ec", "ec", "ec", "ec"]);
      }
    } finally {
      vi.unstubAllEnvs();
      vi.resetModules();
      primary.close();
      fs.rmSync(home, { recursive: true, force: true });
    }
  }

  it.each([
    [{ status: 400, body: '{"error":"invalid_grant"}' }, { ok: false, reason: "password", seconds: 0 }],
    [{ status: 400, body: '{"error":"invalid_grant"}', headers: { "retry-after": "1" } }, { ok: false, reason: "password", seconds: 1 }],
    [{ status: 400, body: "{}", headers: { "retry-after": "64" } }, { ok: false, reason: "limited", seconds: 64 }],
    [{ status: 400, body: "{}", headers: { "retry-after": "900" } }, { ok: false, reason: "limited", seconds: 900 }],
    [{ status: 429, body: "{}", headers: { "retry-after": "42" } }, { ok: false, reason: "limited", seconds: 42 }],
    [{ status: 502, body: "" }, { ok: false, reason: "unreachable", cause: "HTTP 502" }],
    [{ status: 200, body: JSON.stringify({ access_token: jwt("ragon") }) }, { ok: false, reason: "unreachable", cause: "NO_ADMIN_GRANT" }],
  ])("says why Admin got no grant: %j", async (reply, result) => {
    const { home } = accountFixture();
    try {
      const session = new AdminSession(() => home, home, node(reply).transport);
      const asked = await session.state();
      expect(await answer(session)).toEqual(result);
      expect(await session.target()).toBeNull();
      expect(await session.state()).toEqual(asked);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  const OTHER = "other-primary";
  /** `jwt("ragon")` with other claims. */
  const changed = (fields: Record<string, unknown>, org = NODE) => {
    const claims = JSON.parse(Buffer.from(jwt("ragon", org).split(".")[1], "base64url").toString("utf8"));
    return `fixture.${Buffer.from(JSON.stringify({ ...claims, ...fields })).toString("base64url")}.fixture`;
  };
  type Fixture = ReturnType<typeof accountFixture>;
  const setToken = ({ home }: Fixture, accessToken: string, primary = NODE, authority = CA) => {
    const subject = JSON.parse(Buffer.from(accessToken.split(".")[1], "base64url").toString("utf8")).sub;
    writeSignIn(home, { primary, authority, accessToken, subject });
  };
  it.each<[string, (fixture: Fixture) => void]>([
    ["another account on the same node", f => setToken(f, changed({ sub: "second-user", preferred_username: "second-admin" }))],
    ["another account with the same name", f => setToken(f, changed({ sub: "second-user" }))],
    ["a new session of the same account", f => setToken(f, changed({ "https://ragon.dev/auth": { org: NODE, sid: 2 } }))],
    ["the same name on another node", f => {
      fs.writeFileSync(path.join(f.home, "config.toml"), 'chatgpt_base_url = "https://other.example:8000/backend-api/"');
      setToken(f, changed({}, OTHER), OTHER);
    }],
    ["a node of this id under another authority", f => setToken(f, jwt("ragon"), NODE, MACHINE)],
  ])("sends no password when the active sign-in became %s while the dialog was open", async (_case, change) => {
    const fixture = accountFixture();
    try {
      const { sent, transport } = node(granted);
      const session = new AdminSession(() => fixture.home, fixture.home, transport);
      const asked = await bindingOf(session);
      change(fixture);
      expect(await session.adminSignIn("fixture-password", asked)).toEqual({ ok: false, reason: "changed" });
      expect(sent).toEqual([]);
      expect(await session.target()).toBeNull();
      // Asked again, for the one active now, the password goes there.
      expect(await session.state()).toMatchObject({ wants: "password" });
      expect(await bindingOf(session)).not.toBe(asked);
      await answer(session);
      expect(sent).toHaveLength(1);
    } finally {
      fs.rmSync(fixture.home, { recursive: true, force: true });
    }
  });

  it("names the account and node its binding is about, as the launcher's files have them now", async () => {
    const fixture = accountFixture();
    try {
      const session = new AdminSession(() => fixture.home, fixture.home, node(granted).transport);
      expect(await session.state()).toMatchObject({ account: username, node: "primary.example" });
      setToken(fixture, changed({ sub: "second-user", preferred_username: "second-admin", "https://ragon.dev/auth": { org: NODE, sid: 2, primary_name: "studio" } }));
      expect(await session.state()).toMatchObject({ wants: "password", account: "second-admin", node: "studio" });
    } finally {
      fs.rmSync(fixture.home, { recursive: true, force: true });
    }
  });

  it.each([
    ["another account", { sub: "second-user", preferred_username: "second-admin" }],
    ["a new session", { "https://ragon.dev/auth": { org: NODE, sid: 2 } }],
    ["a new token of the same session", { iat: 1 }],
  ])("does not know the sign-in method when the store got %s while the node answered", async (_case, fields) => {
    const fixture = accountFixture();
    try {
      const bearers: (string | undefined)[] = [];
      let replace = true;
      const session = new AdminSession(() => fixture.home, fixture.home, async (request) => {
        bearers.push(request.headers.Authorization);
        if (replace) setToken(fixture, changed(fields));
        replace = false;
        return { status: 200, body: JSON.stringify(METHODS) };
      });
      expect(await session.state()).toMatchObject({ wants: "unknown", account: username });
      expect(await session.state()).toMatchObject({ wants: "password" });
      expect(bearers).toEqual([`Bearer ${jwt("ragon")}`, `Bearer ${changed(fields)}`]);
    } finally {
      fs.rmSync(fixture.home, { recursive: true, force: true });
    }
  });

  it("takes no binding of another run, and none that is empty", async () => {
    const { home } = accountFixture();
    try {
      const { sent, transport } = node(granted);
      const earlier = await bindingOf(new AdminSession(() => home, home, transport));
      const session = new AdminSession(() => home, home, transport);
      for (const binding of [earlier, ""]) {
        expect(await session.adminSignIn("fixture-password", binding)).toEqual({ ok: false, reason: "changed" });
      }
      expect(sent).toEqual([]);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("asks for no password, and sends none, without an administrator on a pinned primary", async () => {
    const fixture = accountFixture();
    const { home } = fixture;
    try {
      const { sent, transport } = node(granted);
      const session = new AdminSession(() => home, home, transport);
      const binding = await bindingOf(session);
      const nothing = { wants: null };
      setToken(fixture, changed({ "https://api.openai.com/auth": { chatgpt_plan_type: "user" } }));
      expect(await session.state()).toEqual(nothing);
      expect(await session.adminSignIn("fixture-password", binding)).toEqual({ ok: false, reason: "unreachable", cause: "NO_SIGNED_IN_PRIMARY" });
      setToken(fixture, jwt("ragon"));
      expect(await session.state()).toMatchObject({ wants: "password", binding });
      fs.rmSync(pinOf(home));
      expect(await session.state()).toEqual(nothing);
      expect(await session.adminSignIn("fixture-password", binding)).toEqual({ ok: false, reason: "unreachable", cause: "NO_SIGNED_IN_PRIMARY" });
      expect(sent).toEqual([]);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  const COMPANY = { issuer: "https://idp.test" };
  it.each<[string, () => Promise<{ status: number; body: string }>, string]>([
    ["a healthy company account", async () => ({ status: 200, body: JSON.stringify({ password: false, company: COMPANY, available: true }) }), "company"],
    ["a healthy account with a password", async () => ({ status: 200, body: JSON.stringify(METHODS) }), "password"],
    ["an account with both", async () => ({ status: 200, body: JSON.stringify({ password: true, company: COMPANY, available: true }) }), "password"],
    ["no answer in time", async () => { throw new Error("no answer"); }, "unknown"],
    ["an expired access token", async () => ({ status: 401, body: '{"password":true}' }), "unknown"],
    ["a server error", async () => ({ status: 500, body: '{"password":true}' }), "unknown"],
    ["a node without the route", async () => ({ status: 404, body: "" }), "unknown"],
    ["an answer that is no JSON", async () => ({ status: 200, body: "<html>" }), "unknown"],
    ["an answer that names no method", async () => ({ status: 200, body: "{}" }), "unknown"],
  ])("knows how the account signs in only from the node's own word: %s", async (_case, reply, wants) => {
    const { home } = accountFixture();
    try {
      const seen: AdminRequest[] = [];
      const session = new AdminSession(() => home, home, async (request) => {
        seen.push(request);
        return reply();
      });
      expect(await session.state()).toMatchObject({ wants });
      expect(seen).toEqual([expect.objectContaining({
        method: "GET", url: "https://primary.example:8000/ragon/v1/users/me/sign-in-methods", ca: CA, body: null,
        headers: { Authorization: `Bearer ${jwt("ragon")}`, Accept: "application/json" },
      })]);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("gives out no grant that has run out, and wants the password when Admin is opened again", async () => {
    const { home } = accountFixture();
    try {
      const ending = JSON.parse(Buffer.from(jwt("ragon-web").split(".")[1], "base64url").toString("utf8"));
      const token = (exp: number) => `fixture.${Buffer.from(JSON.stringify({ ...ending, exp })).toString("base64url")}.fixture`;
      let next = token(Date.now() / 1000 + 600);
      const session = new AdminSession(() => home, home, async (request) =>
        ({ status: 200, body: JSON.stringify(request.method === "GET" ? METHODS : { access_token: next }) }));
      const binding = await bindingOf(session);
      await session.adminSignIn("fixture-password", binding);
      expect(await session.target()).not.toBeNull();
      next = token(Date.now() / 1000 - 1);
      await session.adminSignIn("fixture-password", binding);
      expect(await session.target()).toBeNull();
      expect(await session.state()).toMatchObject({ wants: "password" });
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("sends nothing when the node has no pinned CA", async () => {
    const seen: AdminRequest[] = [];
    const forwarder = new AdminForwarder(async () => TARGET, async (request) => { seen.push(request); return { status: 200, body: "{}" }; }, async () => null);
    await expect(forwarder.forward({ type: "admin/nodes" })).rejects.toThrow(/pinned CA/);
    expect(seen).toEqual([]);
  });

  it("vets picks against the selected node within the current session", async () => {
    const member = "323e4567-e89b-42d3-a456-426614174222";
    let current: AdminTarget = TARGET;
    const seen: AdminRequest[] = [];
    const forwarder = new AdminForwarder(async () => current, async request => {
      seen.push(request);
      return { status: 200, body: '{"items":[{"id":"a"}]}' };
    }, async () => CA);
    await forwarder.forward({ type: "admin/pick", node: member, list: "labs.list" });
    const run = { type: "admin/run", node: member, action: "labs.set", inputs: { switch: "b", on: true }, nonce: NONCE };
    await expect(forwarder.forward(run)).rejects.toThrow();
    await forwarder.forward({ ...run, node: NODE });
    expect(new URL(seen[0].url).pathname).toBe(`/api/admin/v1/nodes/${member}/choices/labs.list`);
    current = { ...TARGET, token: "replacement.sample.session" };
    await forwarder.forward(run);
    expect(seen).toHaveLength(3);
  });
});

describe("what became of an action after its answer arrived (bug #6336)", () => {
  const run = { type: "admin/run", node: NODE, action: "airgap.set", inputs: { level: "off" }, nonce: NONCE, stepUp: "step-tok", nodeName: "studio" };

  it("is unknown when an accepted answer cannot be read, and refused when the node refused it (bug #6336)", async () => {
    await expect(recorder(200, "not json").forwarder.forward(run)).resolves.toEqual({ status: 0, body: null, lost: true });
    await expect(recorder(403, "not json").forwarder.forward(run)).rejects.toThrow(/./);
    await expect(recorder(403).forwarder.forward(run)).resolves.toEqual({ status: 403, body: {} });
  });

  it("is unknown when the sign-in changes while the answer is on its way (bug #6336)", async () => {
    let current: AdminTarget = TARGET;
    const forwarder = new AdminForwarder(async () => current, async () => {
      current = { ...TARGET, token: "replacement.sample.session" };
      return { status: 200, body: "{}" };
    }, async () => CA);
    await expect(forwarder.forward(run)).resolves.toEqual({ status: 0, body: null, lost: true });
  });
});

describe("the transport (a loopback server with its own certificate)", () => {
  let openssl = true;
  try {
    execFileSync("openssl", ["version"], { stdio: "ignore" });
  } catch {
    openssl = false;
  }
  function certificate(dir: string, name: string, subject: string, san: string): { key: string; cert: string } {
    // Apple's LibreSSL 2.8 on macOS 12 has no `req -addext`; `-config` with `-extensions v3_req` works there and on OpenSSL 3.
    const config = path.join(dir, `${name}.cnf`);
    fs.writeFileSync(config, `[req]\ndistinguished_name = dn\nx509_extensions = v3_req\n[dn]\n[v3_req]\nsubjectAltName = ${san}\n`);
    execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", path.join(dir, `${name}-k.pem`), "-out", path.join(dir, `${name}-c.pem`), "-days", "1", "-subj", subject, "-config", config, "-extensions", "v3_req"], { stdio: "ignore" });
    return { key: fs.readFileSync(path.join(dir, `${name}-k.pem`), "utf8"), cert: fs.readFileSync(path.join(dir, `${name}-c.pem`), "utf8") };
  }
  const headers = { Authorization: "Bearer t", Origin: "app://-" };

  it.skipIf(!openssl)("sends the URL's authority as Host, chains to the pinned CA, and refuses another CA before writing", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "admin-tls-"));
    try {
      const good = certificate(dir, "good", "/CN=localhost", "IP:127.0.0.1,DNS:localhost");
      const other = certificate(dir, "other", "/CN=localhost", "IP:127.0.0.1,DNS:localhost");
      const requests: string[] = [];
      const server = https.createServer({ key: good.key, cert: good.cert }, (request, response) => {
        requests.push(`${request.method} ${request.url} ${request.headers.authorization} host=${request.headers.host}`);
        response.setHeader("content-type", "application/json");
        response.end('{"ok":true}');
      });
      await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
      const port = (server.address() as AddressInfo).port;
      const url = `https://127.0.0.1:${port}/api/admin/nodes`;
      try {
        const reply = await pinnedHttps({ method: "GET", url, ca: good.cert, node: null, headers, body: null });
        expect(reply).toMatchObject({ status: 200, body: '{"ok":true}' });
        // The reply's headers come back lower-cased, so Retry-After can reach the Ask box.
        expect(reply.headers?.["content-type"]).toBe("application/json");
        expect(reply.bodyBytes).toBeUndefined();
        expect(requests).toEqual([`GET /api/admin/nodes Bearer t host=127.0.0.1:${port}`]);
        await expect(pinnedHttps({ method: "GET", url, ca: other.cert, node: null, headers, body: null })).rejects.toThrow(/pinned CA/);
        expect(requests).toHaveLength(1);
        // The name must match too: a CA-signed certificate for another host is refused.
        await expect(pinnedHttps({ method: "GET", url: `https://localhost:${port}/x`, ca: good.cert, node: null, headers, body: null })).resolves.toMatchObject({ status: 200 });
      } finally {
        server.close();
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it.skipIf(!openssl)("refuses a certificate for another name, and settles when the body is reset", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "admin-tls-"));
    try {
      const named = certificate(dir, "named", "/CN=elsewhere", "DNS:elsewhere");
      const wrong = https.createServer({ key: named.key, cert: named.cert }, (_request, response) => response.end("{}"));
      await new Promise<void>((resolve) => wrong.listen(0, "127.0.0.1", resolve));
      try {
        const url = `https://127.0.0.1:${(wrong.address() as AddressInfo).port}/x`;
        await expect(pinnedHttps({ method: "GET", url, ca: named.cert, node: null, headers, body: null })).rejects.toThrow(/pinned CA/);
      } finally {
        wrong.close();
      }
      const good = certificate(dir, "reset", "/CN=localhost", "IP:127.0.0.1");
      const resetting = https.createServer({ key: good.key, cert: good.cert }, (request, response) => {
        response.writeHead(200, { "content-length": "100" });
        response.write("{");
        setTimeout(() => request.socket.destroy(), 20);
      });
      await new Promise<void>((resolve) => resetting.listen(0, "127.0.0.1", resolve));
      try {
        const url = `https://127.0.0.1:${(resetting.address() as AddressInfo).port}/x`;
        await expect(pinnedHttps({ method: "GET", url, ca: good.cert, node: null, headers, body: null })).rejects.toThrow(/did not answer/);
      } finally {
        resetting.close();
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it.skipIf(!openssl)("answers that the reply was lost only when an action was written (bug #6336)", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "admin-tls-"));
    try {
      const good = certificate(dir, "lost", "/CN=localhost", "IP:127.0.0.1");
      const other = certificate(dir, "unpinned", "/CN=localhost", "IP:127.0.0.1");
      const written: string[] = [];
      const server = https.createServer({ key: good.key, cert: good.cert }, (request) => {
        request.resume();
        request.on("end", () => {
          written.push(`${request.method} ${request.url}`);
          request.socket.destroy();
        });
      });
      await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
      const target = { ...TARGET, url: `https://127.0.0.1:${(server.address() as AddressInfo).port}` };
      const run = { type: "admin/run", node: NODE, action: "airgap.set", inputs: { level: "off" }, nonce: NONCE, stepUp: "step-tok", nodeName: "studio" };
      try {
        const pinned = new AdminForwarder(async () => target, pinnedHttps, async () => good.cert);
        await expect(pinned.forward(run)).resolves.toEqual({ status: 0, body: null, lost: true });
        expect(written).toEqual(["POST /api/admin/run"]);
        // A read that got no answer ran nothing, and keeps its own reason.
        await expect(pinned.forward({ type: "admin/nodes" })).rejects.toThrow(/did not answer/);
        const unpinned = new AdminForwarder(async () => target, pinnedHttps, async () => other.cert);
        await expect(unpinned.forward(run)).rejects.toThrow(/pinned CA/);
        expect(written).toHaveLength(2);
      } finally {
        server.close();
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it.skipIf(!openssl)("shows the page a plain sentence when nothing listens, never the address", async () => {
    await expect(pinnedHttps({ method: "GET", url: "https://127.0.0.1:1/x", ca: CA, node: null, headers, body: null })).rejects.toThrow(/^The primary did not answer\.$/);
  });

  it("reads the primary's public certificate authority without a token, and says when there is none", async () => {
    const seen: AdminRequest[] = [];
    const authority = "ab".repeat(32);
    const headers = { "x-ragon-lan-web": "https://box.local:8443", "x-ragon-authority": authority.toUpperCase() };
    const replies = [{ status: 200, body: "PEM", headers }, { status: 404, body: "no certificate" }, { status: 200, body: "PEM", headers: { "x-ragon-authority": "ab" } }, { status: 500, body: "x" }];
    const forwarder = new AdminForwarder(
      async () => ({ url: "https://primary.example:3100", nodeId: NODE, token: "jwt-admin" }),
      async (request) => { seen.push(request); return replies[seen.length - 1]!; },
      async () => CA,
    );
    const ask = () => forwarder.forward({ type: "admin/public/authority" });
    const origin = "https://primary.example:3100";
    const own = { web: headers["x-ragon-lan-web"] };
    expect(await ask()).toEqual({ status: 200, body: { ok: true, pem: "PEM", ...own, authority } });
    expect(await ask()).toEqual({ status: 200, body: { ok: true, pem: null, web: null, authority: null } });
    expect(await ask()).toEqual({ status: 200, body: { ok: true, pem: "PEM", web: null, authority: null } });
    expect(await ask()).toEqual({ status: 500, body: {} });
    expect(seen[0]).toEqual({ method: "GET", url: `${origin}/ragon/v1/ca.pem`, ca: CA, node: NODE, headers: {}, body: null });
    await expect(forwarder.forward({ type: "admin/public/authority", path: "/x" })).rejects.toBeInstanceOf(AdminRefusal);
    expect(seen).toHaveLength(4);
  });

  it("forwards vetted admin/bundleDownload binary archives and refuses malformed bundleDownload messages", async () => {
    const seen: AdminRequest[] = [];
    const gzipPayload = Buffer.from([0x1f, 0x8b, 0x08, 0x00, 0xaa, 0xbb, 0xcc, 0xdd]);
    const forwarder = new AdminForwarder(
      async () => ({ url: "https://primary.example:3100", nodeId: NODE, token: "jwt-admin" }),
      async (request) => {
        seen.push(request);
        return {
          status: 200,
          body: gzipPayload.toString("latin1"),
          bodyBytes: new Uint8Array(gzipPayload),
          headers: {
            "content-type": "application/gzip",
            "content-disposition": 'attachment; filename="ragon-support-primary-0123456789abcdef.tar.gz"',
          },
        };
      },
      async () => CA,
    );

    for (const bad of [
      { type: "admin/bundleDownload", node: NODE, job: "not-a-job-id" },
      { type: "admin/bundleDownload", node: "../escape", job: "0123456789abcdef" },
      { type: "admin/bundleDownload", node: NODE, job: "0123456789abcdef", extra: true },
    ]) {
      await expect(forwarder.forward(bad)).rejects.toThrow(AdminRefusal);
    }
    expect(seen).toHaveLength(0);

    const ok = await forwarder.forward({
      type: "admin/bundleDownload",
      node: NODE,
      job: "0123456789abcdef",
    });
    expect(seen).toHaveLength(1);
    expect(seen[0].method).toBe("POST");
    expect(seen[0].url).toBe("https://primary.example:3100/api/admin/jobs/0123456789abcdef/download");
    expect(seen[0].body).toBe(JSON.stringify({ node: NODE }));
    expect(ok).toEqual({
      status: 200,
      body: {
        ok: true,
        fileName: "ragon-support-primary-0123456789abcdef.tar.gz",
        bytesBase64: gzipPayload.toString("base64"),
      },
    });
  });

  it("vets A1-F3-airgap and A51 sidecars actions and refuses invalid levels or key minting", async () => {
    const seen: AdminRequest[] = [];
    const forwarder = new AdminForwarder(
      async () => ({ url: "https://primary.example:3100", nodeId: NODE, token: "jwt-admin" }),
      async (request) => {
        seen.push(request);
        return { status: 200, body: JSON.stringify({ ok: true, result: { ok: true, fields: {} } }) };
      },
      async () => CA,
    );

    const nonce = "0c9d8e7f-6a5b-4c3d-9e1f-2a3b4c5d6e7f";
    for (const bad of [
      { type: "admin/run", node: NODE, action: "airgap.set", inputs: { level: "duckduckgo" }, nonce },
      { type: "admin/run", node: NODE, action: "airgap.set", inputs: {}, nonce },
      { type: "admin/run", node: NODE, action: "admin.key.mint", inputs: { name: "ops", actions: ["airgap.set"], expires: "7d" }, nonce },
    ]) {
      await expect(forwarder.forward(bad)).rejects.toThrow(AdminRefusal);
    }
    expect(seen).toHaveLength(0);

    for (const good of [
      { type: "admin/run", node: NODE, action: "airgap.status", inputs: {}, nonce },
      { type: "admin/run", node: NODE, action: "airgap.set", inputs: { level: "on" }, nonce },
      { type: "admin/run", node: NODE, action: "airgap.set", inputs: { level: "off" }, nonce },
      { type: "admin/run", node: NODE, action: "images.start", inputs: { noSiglip: true }, nonce },
      { type: "admin/run", node: NODE, action: "voice.start", inputs: {}, nonce },
    ]) {
      const answer = await forwarder.forward(good);
      expect(answer.status).toBe(200);
    }
    expect(seen).toHaveLength(5);
  });

  it("sends the confirm naming the target on a destructive message that stays on the old route", async () => {
    const seen: AdminRequest[] = [];
    const forwarder = new AdminForwarder(
      async () => ({ url: "https://primary.example:3100", nodeId: NODE, token: "jwt-admin" }),
      async (request) => {
        seen.push(request);
        if (listOf(request.url) === "node.user.list") {
          return { status: 200, body: JSON.stringify({ items: [{ id: "boss" }] }) };
        }
        return { status: 200, body: JSON.stringify({ ok: true, result: {} }) };
      },
      async () => CA,
    );
    const nonce = "0c9d8e7f-6a5b-4c3d-9e1f-2a3b4c5d6e7f";
    await forwarder.forward({ type: "admin/pick", node: NODE, list: "node.user.list" });
    await forwarder.forward({ type: "admin/run", node: NODE, action: "backup.restore", inputs: { backup: "b1" }, nonce });
    await forwarder.forward({ type: "admin/run", node: NODE, action: "signal.pair-code", inputs: { user: "boss", ttl: "1h" }, nonce });
    await forwarder.forward({ type: "admin/run", node: NODE, action: "chat.pair-code", inputs: { user: "boss", ttl: "1h" }, nonce });
    const runs = seen.filter(request => request.url.endsWith("/api/admin/run")).map(request => JSON.parse(request.body ?? "{}").confirm);
    expect(runs).toEqual([
      { action: "backup.restore", nodeId: NODE, target: "b1" },
      { action: "signal.pair-code", nodeId: NODE, target: NODE },
      { action: "chat.pair-code", nodeId: NODE, target: NODE },
    ]);
  });

  it("vets A53 cert.list, key pickers, and key revocations while refusing unpicked or malformed targets", async () => {
    const member = "323e4567-e89b-42d3-a456-426614174222";
    const keySelector = "0123456789abcdef0123456789abcdef:fedcba9876543210fedcba9876543210";
    const seen: AdminRequest[] = [];
    const forwarder = new AdminForwarder(
      async () => ({ url: "https://primary.example:3100", nodeId: NODE, token: "jwt-admin" }),
      async (request) => {
        seen.push(request);
        const url = new URL(request.url);
        const list = listOf(url.toString());
        if (list) {
          if (list === "cert.list") return { status: 200, body: JSON.stringify({ items: [] }) };
          if (list === "admin.keys") return { status: 200, body: JSON.stringify({ items: [{ id: "ops-monitor" }] }) };
          if (list === "node.user.list") return { status: 200, body: JSON.stringify({ items: [{ id: "ana" }] }) };
          if (list === "node.user.keys") return { status: 200, body: JSON.stringify({ items: [{ id: keySelector }] }) };
        }
        return { status: 200, body: JSON.stringify({ ok: true, result: { ok: true, fields: {} } }) };
      },
      async () => CA,
    );

    const nonce = "1c9d8e7f-6a5b-4c3d-9e1f-2a3b4c5d6e7f";
    expect((await forwarder.forward({ type: "admin/run", node: NODE, action: "cert.list", inputs: {}, nonce })).status).toBe(200);
    expect((await forwarder.forward({ type: "admin/run", node: member, action: "cert.list", inputs: {}, nonce })).status).toBe(200);

    // Populate session pick lists on `member` and `NODE`.
    await forwarder.forward({ type: "admin/pick", node: NODE, list: "cert.list" });
    await forwarder.forward({ type: "admin/pick", node: NODE, list: "admin.keys" });
    await forwarder.forward({ type: "admin/pick", node: member, list: "node.user.list" });
    await forwarder.forward({ type: "admin/pick", node: member, list: "node.user.keys" });

    // Empty `cert.list` pick refuses `cert.renew` and `cert.revoke`, and unknown key picks fail before HTTPS.
    const countBeforeBad = seen.length;
    for (const bad of [
      { type: "admin/run", node: NODE, action: "cert.list", inputs: { extra: true }, nonce },
      { type: "admin/run", node: NODE, action: "cert.renew", inputs: { cert: "model_gate" }, nonce },
      { type: "admin/run", node: NODE, action: "cert.revoke", inputs: { cert: "model_gate" }, nonce },
      { type: "admin/run", node: NODE, action: "admin.key.revoke", inputs: { key: "other-key" }, nonce },
      { type: "admin/run", node: member, action: "node.user.stop", inputs: { name: "ana", key: "wrong-selector" }, nonce },
    ]) {
      await expect(forwarder.forward(bad)).rejects.toThrow(AdminRefusal);
    }
    expect(seen).toHaveLength(countBeforeBad);

    expect((await forwarder.forward({
      type: "admin/run",
      node: member,
      action: "node.user.stop",
      inputs: { name: "ana", key: keySelector },
      nonce,
    })).status).toBe(200);
    expect((await forwarder.forward({
      type: "admin/run",
      node: NODE,
      action: "admin.key.revoke",
      inputs: { key: "ops-monitor" },
      nonce,
    })).status).toBe(200);
  });

  it("C12b forwards vetted admin/v1/unlock POST to /api/admin/v1/session:unlock and passes 423 status through", async () => {
    const { seen, forwarder: lockedForwarder } = recorder(423, JSON.stringify({ locked: "idle", error: "Locked." }));
    const lockedReply = await lockedForwarder.forward({ type: "admin/nodes" });
    expect(lockedReply.status).toBe(423);
    expect(seen[0].url).toBe("https://primary.example:3100/api/admin/nodes");

    const { seen: unlockSeen, forwarder: unlockForwarder } = recorder(200, JSON.stringify({ ok: true }));
    await expect(unlockForwarder.forward({ type: "admin/v1/unlock", password: "" })).rejects.toThrow(AdminRefusal);
    await expect(unlockForwarder.forward({ type: "admin/v1/unlock", password: "pw", extra: true })).rejects.toThrow(AdminRefusal);
    expect(unlockSeen).toEqual([]);

    const unlocked = await unlockForwarder.forward({ type: "admin/v1/unlock", password: "real-account-password" });
    expect(unlocked).toEqual({ status: 200, body: { ok: true } });
    expect(unlockSeen[0].method).toBe("POST");
    expect(unlockSeen[0].url).toBe("https://primary.example:3100/api/admin/v1/session:unlock");
  });

  it("rv4: forwards lost-acknowledgement getOperation and audit.search reconciliation reads to official v1 endpoints", async () => {
    const { seen, forwarder } = recorder(200, '{"items":[],"nextPageToken":null}');
    await forwarder.forward({
      type: "admin/run",
      node: NODE,
      action: "audit.search",
      inputs: { action: "node.disable", from: "2026-12-15", to: "2026-12-17", result: "any" },
      nonce: NONCE,
    });
    await forwarder.forward({
      type: "admin/job",
      node: NODE,
      job: "0123456789abcdef",
    });
    expect(seen.map(req => [req.method, req.url])).toEqual([
      ["GET", `https://primary.example:3100/api/admin/v1/nodes/${NODE}/audit-events?action=node.disable&from=2026-12-15&result=any&to=2026-12-17`],
      ["GET", `https://primary.example:3100/api/admin/v1/nodes/${NODE}/operations/0123456789abcdef`],
    ]);
    expect(seen[0].body).toBeNull();
    expect(seen[1].body).toBeNull();
  });
});
