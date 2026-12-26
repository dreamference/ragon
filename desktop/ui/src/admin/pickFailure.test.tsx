// @vitest-environment happy-dom
// A form whose pick list could not be read says why (tracker #4273): an empty list looked like "there are
// none" for every member of a group. The page and its transport are the app's own; only the node's answers
// are stood in for.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { AdminPage } from "./AdminShell";
import { fakeNode, PRIMARY } from "./pages/fakeNode.testkit";
import { connectAdmin } from "./production";
import type { NodeInfo, Session } from "./transport";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const node: NodeInfo = { id: PRIMARY, name: "Primary", state: "online" };
const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false } as Session;
const why = "This node runs 0.9.11; update it to use this page.";
let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});

async function show(pick: { status: number; body: object }) {
  const asked: string[] = [];
  const fake = fakeNode({
    risks: { "adapter.install": "change", "adapter.remove": "risky" },
    read: () => undefined,
    act: () => { throw new Error("nothing is sent here"); },
  });
  const transport = await connectAdmin(async message => {
    const m = message as Record<string, unknown>;
    if (m.type !== "admin/pick") return fake.send(message);
    asked.push(String(m.list));
    return pick;
  }, true);
  const area = transport.catalogue(PRIMARY).find(action => action.id === "adapter.remove")!.area;
  await act(async () => root.render(<AdminPage {...{ area, node, session, transport }} openJob={() => {}} />));
  await vi.waitFor(async () => { await act(async () => {}); expect(asked.length).toBeGreaterThan(0); });
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); });
}
const alerts = () => [...host.querySelectorAll("[role=alert]")].map(line => line.textContent);

it("shows the node's reason once when its pick lists cannot be read", async () => {
  await show({ status: 502, body: { error: why } });
  expect(alerts()).toEqual([why]);
});

it("shows nothing when the lists are read, also when they are empty", async () => {
  await show({ status: 200, body: { items: [] } });
  expect(alerts()).toEqual([]);
});
