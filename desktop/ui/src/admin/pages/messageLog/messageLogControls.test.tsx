// @vitest-environment happy-dom
// The message log under the real Audit page, over the app's own transport: Retry after a failed load, and Older and
// Newer. Only the primary's log is stood in for; it answers a page of records after a place, as the server does.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AdminPage } from "../../AdminShell";
import { connectAdmin } from "../../production";
import type { NodeInfo, Session } from "../../transport";
import { fakeNode, PRIMARY } from "../fakeNode.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const node: NodeInfo = { id: PRIMARY, name: "Primary", state: "online" };
const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false } as Session;
const START = Date.parse("2026-01-02T03:04:05Z") / 1000;

let host: HTMLDivElement;
let root: Root;
let log: { time: number; direction: string; chat: string; sender: string; text: string }[];
/** The places the page asked from, and how many records it wanted. */
let asked: [string, number, number][];
let failing: boolean;

const section = () => host.querySelector<HTMLElement>('[data-admin-section="message-log"]')!;
const texts = () => [...section().querySelectorAll("tbody tr")].map(row => row.lastElementChild!.textContent);
const button = (name: string) => {
  const found = [...section().querySelectorAll("button")].filter(each => each.textContent === name);
  expect(found, `button ${name}`).toHaveLength(1);
  return found[0];
};
const press = (name: string) => act(async () => button(name).click());
const until = (check: () => void) => vi.waitFor(async () => { await act(async () => {}); check(); });
const page = (first: number, last: number) => Array.from({ length: last - first + 1 }, (_, n) => `message ${first + n}`);

async function show(): Promise<void> {
  const fake = fakeNode({ risks: {}, read: () => undefined, act: () => { throw new Error("the log changes nothing"); } });
  const send: typeof fake.send = async message => {
    const m = message as Record<string, unknown>;
    if (m.type === "admin/nodes") {
      const reply = await fake.send(message);
      return { ...reply, body: { ...(reply.body as object), messageLog: true } };
    }
    if (m.type !== "admin/v1/messageLog") return fake.send(message);
    const after = m.after as number, limit = m.limit as number;
    asked.push([String(m.node), after, limit]);
    if (failing) return { status: 503, body: { error: "unavailable" } };
    return { status: 200, body: { records: log.slice(after, after + limit), next: after + limit < log.length ? after + limit : null, keepDays: 30 } };
  };
  const transport = await connectAdmin(send, true);
  await act(async () => root.render(<AdminPage area="audit" {...{ node, session, transport }} openJob={() => {}} />));
  await until(() => { expect(asked).toHaveLength(1); expect(section().textContent).not.toContain("Reading the message log…"); });
}

beforeEach(() => {
  log = Array.from({ length: 120 }, (_, n) => ({ time: START + n, direction: n % 2 ? "out" : "in", chat: "Family", sender: n % 2 ? "Ragon" : "Mina", text: `message ${n + 1}` }));
  asked = [];
  failing = false;
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});

describe("the message log's list and Try again (#3419)", () => {
  it("lists who wrote what, where and when", async () => {
    log = log.slice(0, 2);
    await show();
    const rows = [...section().querySelectorAll("tbody tr")].map(row => [...row.children].map(cell => cell.textContent!.replace(/\s/g, " ")));
    expect(rows).toEqual([
      ["Jan 2, 2026, 3:04:05 AM", "Received", "Family", "Mina", "message 1"],
      ["Jan 2, 2026, 3:04:06 AM", "Sent", "Family", "Ragon", "message 2"],
    ]);
  });

  it("says when the log cannot be read, and Try again shows it", async () => {
    failing = true;
    await show();
    expect(section().querySelector('[role="alert"]')?.textContent).toBe("The message log could not be read.");
    expect(texts()).toEqual([]);
    expect(section().textContent).not.toContain("No messages on this page.");

    await press("Try again");
    await until(() => expect(asked).toHaveLength(2));
    expect(section().querySelector('[role="alert"]')).not.toBeNull();

    failing = false;
    await press("Try again");
    await until(() => expect(texts()).toEqual(page(1, 50)));
    expect(section().querySelector('[role="alert"]')).toBeNull();
    expect([...section().querySelectorAll("button")].map(each => each.textContent)).toEqual(["Older messages", "Newer messages"]);
  });
});

describe("the message log's Older and Newer (#3423)", () => {
  it("reads on from where the page ended, goes back the same way, and stops at both ends", async () => {
    await show();
    expect(texts()).toEqual(page(1, 50));
    expect([button("Older messages").disabled, button("Newer messages").disabled]).toEqual([true, false]);

    await press("Newer messages");
    await until(() => expect(texts()).toEqual(page(51, 100)));
    expect([button("Older messages").disabled, button("Newer messages").disabled]).toEqual([false, false]);
    await press("Newer messages");
    await until(() => expect(texts()).toEqual(page(101, 120)));
    expect([button("Older messages").disabled, button("Newer messages").disabled]).toEqual([false, true]);

    await press("Older messages");
    await until(() => expect(texts()).toEqual(page(51, 100)));
    await press("Older messages");
    await until(() => expect(texts()).toEqual(page(1, 50)));
    expect(button("Older messages").disabled).toBe(true);
    expect(asked).toEqual([0, 50, 100, 50, 0].map(after => [PRIMARY, after, 50]));
  });
});
