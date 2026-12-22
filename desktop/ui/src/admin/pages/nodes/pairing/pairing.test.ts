import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { afterEach, expect, it, vi } from "vitest";
import { connectAdmin, webAdminMessage } from "../../../production";
import { PairingQueue } from "./PairingPanel";
import type { PendingPairing } from "./api";

const id = "a".repeat(32);
const code = "ABCD-EFGH-JKMN-PQRS";
const nodeId = "fixture-secondary";
const pending = { id, node_id: nodeId, code, expires: 1600 };
const disabled = { status: 404, body: { error: { code: "unknown_url" } } };
const approved = { status: 200, body: { id, status: "approved" } };
type Reply = { status: number; body: unknown };

async function fixture(queue: Reply, decision: Reply = approved, accounts = true) {
  const calls: object[] = [];
  const transport = await connectAdmin(async message => {
    switch (message.type) {
      case "admin/nodes": return { status: 200, body: { primary: "fixture-primary", nodes: [
        { id: "fixture-primary", name: "Primary" },
      ] } };
      case "admin/catalogue": return { status: 200, body: { actions: {} } };
      case "admin/pairingRequests": calls.push(message); return queue;
      case "admin/pairingApprove": calls.push(message); return decision;
      default: throw new Error("Unexpected request");
    }
  }, accounts);
  return { api: transport.pairing!, calls };
}

function markup(requests: PendingPairing[] | null) {
  return render(h(PairingQueue, { requests, busy: false, notice: "", refresh() {}, approve() {} }));
}

afterEach(() => vi.unstubAllGlobals());

it("shows the identity, matching code and a single approval button when pairing is on", async () => {
  const { api, calls } = await fixture({ status: 200, body: { requests: [pending], overflow: false } });
  const html = markup(await api.pending());
  expect(html).toContain(nodeId);
  expect(html).toContain(`<code>${code}</code>`);
  expect(html.match(/>Approve<\/button>/g)).toHaveLength(1);
  expect(calls).toEqual([{ type: "admin/pairingRequests" }]);
});

it("shows no pairing controls when the primary switches pairing off", async () => {
  const { api } = await fixture(disabled, disabled);
  expect(markup(await api.pending())).toBe("");
  expect(await api.approve(id)).toEqual({ status: "unavailable" });
});

it("offers no pairing API for the accounts-off local owner", async () => {
  const { api } = await fixture(disabled, approved, false);
  expect(api).toBeUndefined();
});

it("approves with just the request ID and returns the matching audit receipt", async () => {
  const { api, calls } = await fixture(disabled);
  expect(await api.approve(id)).toEqual({ status: "approved", id });
  expect(calls).toEqual([{ type: "admin/pairingApprove", id }]);
  const mismatched = await fixture(disabled, { status: 200, body: { id: "b".repeat(32), status: "approved" } });
  await expect(mismatched.api.approve(id)).rejects.toThrow();
});

it("reports a request that expired or was already decided as stale", async () => {
  const { api } = await fixture(disabled, { status: 404, body: { error: { code: "approval_refused" } } });
  expect(await api.approve(id)).toEqual({ status: "stale" });
});

it("never displays a queue or returns an audit receipt to a denied session", async () => {
  const { api } = await fixture({ status: 404, body: null }, { status: 403, body: {} });
  expect(markup(await api.pending())).toBe("");
  expect(await api.approve(id)).toEqual({ status: "denied" });
});

it("uses the same-origin Admin API on the web with no caching or redirects", async () => {
  vi.stubGlobal("localStorage", { getItem: () => "fixture-session" });
  const fetch = vi.fn(async () => new Response(JSON.stringify(approved.body), {
    headers: { "Content-Type": "application/json" },
  }));
  vi.stubGlobal("fetch", fetch);
  expect(await webAdminMessage({ type: "admin/pairingApprove", id })).toEqual(approved);
  expect(fetch).toHaveBeenCalledExactlyOnceWith("/api/admin/pairingApprove", expect.objectContaining({
    method: "POST", body: JSON.stringify({ id }), credentials: "same-origin", cache: "no-store", redirect: "error",
  }));
});
