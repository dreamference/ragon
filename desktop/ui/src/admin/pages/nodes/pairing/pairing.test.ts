// @vitest-environment happy-dom
import { act, createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup as render } from "react-dom/server";
import { afterEach, expect, it, vi } from "vitest";
import { connectAdmin, webAdminMessage } from "../../../production";
import { PairingPanel, PairingQueue } from "./PairingPanel";
import type { PendingPairing } from "./api";
import { pairingText as text } from "./text";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const id = "a".repeat(32);
const code = "ABCD-EFGH-JKMN-PQRS";
const nodeId = "fixture-secondary";
const primary = "11111111-1111-4111-8111-111111111111";
const pending = { id, nodeId, code, expires: 1600 };
const queueMessage = { type: "admin/v1/pairingRequests", node: primary };
const approveMessage = { type: "admin/v1/approvePairing", node: primary, id };
const disabled = { status: 404, body: { error: { code: "unknown_url" } } };
const approved = { status: 200, body: { id, status: "approved" } };
type Reply = { status: number; body: unknown };

async function fixture(queue: Reply, decision: Reply = approved, accounts = true) {
  const calls: object[] = [];
  const transport = await connectAdmin(async message => {
    switch (message.type) {
      case "admin/nodes": return { status: 200, body: { primary, nodes: [
        { id: primary, name: "Primary" },
      ] } };
      case "admin/catalogue": return { status: 200, body: { actions: {} } };
      case "admin/v1/pairingRequests": calls.push(message); return queue;
      case "admin/v1/approvePairing": calls.push(message); return decision;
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
  const { api, calls } = await fixture({ status: 200, body: { items: [pending], nextPageToken: null, overflow: false } });
  const html = markup(await api.pending());
  expect(html).toContain(nodeId);
  expect(html).toContain(`<code>${code}</code>`);
  expect(html.match(/>Approve<\/button>/g)).toHaveLength(1);
  expect(calls).toEqual([queueMessage]);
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
  const { api, calls } = await fixture({ status: 200, body: { items: [pending] } });
  // Nothing is approved before this primary's queue was read.
  await expect(api.approve(id)).rejects.toThrow();
  expect(calls).toEqual([]);
  await api.pending();
  expect(await api.approve(id)).toEqual({ status: "approved", id });
  expect(calls).toEqual([queueMessage, approveMessage]);
  const mismatched = await fixture(disabled, { status: 200, body: { id: "b".repeat(32), status: "approved" } });
  await mismatched.api.pending();
  await expect(mismatched.api.approve(id)).rejects.toThrow();
  expect(mismatched.calls).toEqual([queueMessage, approveMessage]);
});

it("reports a request that expired or was already decided as stale", async () => {
  const { api } = await fixture(disabled, { status: 404, body: { error: { code: "approval_refused" } } });
  await api.pending();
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
  expect(await webAdminMessage(approveMessage)).toEqual(approved);
  expect(fetch).toHaveBeenCalledExactlyOnceWith(`/api/admin/v1/nodes/${primary}/pairing-requests/${id}:approve`, expect.objectContaining({
    method: "POST", body: "{}", credentials: "same-origin", cache: "no-store", redirect: "error",
  }));
});

it("reads the web page's queue from the v1 route of the primary", async () => {
  vi.stubGlobal("localStorage", { getItem: () => "fixture-session" });
  const fetch = vi.fn(async () => new Response("{}", { headers: { "Content-Type": "application/json" } }));
  vi.stubGlobal("fetch", fetch);
  await webAdminMessage(queueMessage);
  expect(fetch).toHaveBeenCalledExactlyOnceWith(`/api/admin/v1/nodes/${primary}/pairing-requests`,
    expect.objectContaining({ method: "GET", credentials: "same-origin", cache: "no-store", redirect: "error" }));
});

/** The mounted panel over a queue whose answer each test can change between reads. */
async function mounted(first: Reply) {
  const reply = { ...first };
  const { api } = await fixture(reply);
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  await act(async () => root.render(h(PairingPanel, { api })));
  return { host, reply, unmount: () => { act(() => root.unmount()); host.remove(); } };
}

it("says that the first read failed and shows the queue once a refresh reads it", async () => {
  const { host, reply, unmount } = await mounted({ status: 502, body: { error: { code: "target_unavailable" } } });
  expect(host.querySelector("[role=status]")?.textContent).toBe(text.unread);
  const refresh = host.querySelector("button")!;
  await act(async () => refresh.click());
  expect(host.querySelector("[role=status]")?.textContent).toBe(text.unread);
  Object.assign(reply, { status: 200, body: { items: [pending] } });
  await act(async () => refresh.click());
  expect(host.querySelector("[role=status]")?.textContent).toBe("");
  expect(host.textContent).toContain(code);
  expect(refresh.isConnected).toBe(true);
  unmount();
});

it.each([404, 403])("stays hidden when the first read answers %i", async status => {
  const { host, unmount } = await mounted({ status, body: disabled.body });
  expect(host.innerHTML).toBe("");
  unmount();
});

// Bug #5260: the answer says `overflow`, and the page dropped it.
it("says that the full queue turned a node away, and no longer after an approval", async () => {
  const { host, reply, unmount } = await mounted({ status: 200, body: { items: [pending], overflow: false } });
  expect(host.textContent).not.toContain("turned away");
  Object.assign(reply, { body: { items: [pending], overflow: true } });
  const refresh = () => Array.from(host.querySelectorAll("button")).find(b => b.textContent === text.refresh)!;
  await act(async () => refresh().click());
  expect(host.textContent).toContain("The queue is full");
  await act(async () => host.querySelector<HTMLButtonElement>("li button")!.click());
  expect(host.textContent).not.toContain("turned away");
  unmount();
});

it("reads new requests while open and shows when the comparison code expires", async () => {
  vi.useFakeTimers();
  const { host, reply, unmount } = await mounted({ status: 200, body: { items: [] } });
  try {
    reply.body = { items: [pending] };
    await act(async () => { await vi.advanceTimersByTimeAsync(30_000); });
    expect(host.textContent).toContain(code);
    expect(host.querySelector("time")?.dateTime).toBe(new Date(pending.expires * 1000).toISOString());
  } finally {
    unmount();
    vi.useRealTimers();
  }
});
