import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminLayout, AdminPage } from "../../AdminShell";
import { connectAdmin } from "../../production";
import { mockPrimary, type AdminTransport, type Session } from "../../transport";
import { MessageLogPage } from "./MessageLogPage";
import { messageLogController, messageLogRequest, parseMessageLogPage, type MessageLogSource } from "./messageLog";

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };
const noop = () => {};
const record = (n: number, text = `m${n}`) => ({ time: 1_000 + n, direction: n % 2 ? "out" : "in", chat: "wechat:u", sender: "u", text });
const log = (total: number): MessageLogSource & { calls: [number, number][] } => {
  const calls: [number, number][] = [];
  return {
    calls,
    async page(after, limit) {
      calls.push([after, limit]);
      const records = Array.from({ length: Math.min(limit, total - after) }, (_, i) => record(after + i));
      return { records: records as never, next: after + limit < total ? after + limit : null, keepDays: 30 };
    },
  };
};

describe("KW-6 message log page", () => {
  it("pages forward and back with the cursors the primary gave", async () => {
    const source = log(5);
    const controller = messageLogController(source, 2);
    expect((await controller.first()).records.map(r => r.text)).toEqual(["m0", "m1"]);
    expect((await controller.forward()).records.map(r => r.text)).toEqual(["m2", "m3"]);
    const last = await controller.forward();
    expect(last.records.map(r => r.text)).toEqual(["m4"]);
    expect(last.hasNext).toBe(false);
    expect((await controller.forward()).records.map(r => r.text)).toEqual(["m4"]);
    expect((await controller.back()).records.map(r => r.text)).toEqual(["m2", "m3"]);
    expect((await controller.back()).hasPrevious).toBe(false);
    expect(source.calls).toEqual([[0, 2], [2, 2], [4, 2], [2, 2], [0, 2]]);
  });

  it("shows nothing from an answer that is malformed or longer than the page", async () => {
    const bad: unknown[] = [
      { records: [], next: null }, { records: [{ ...record(0), direction: "sideways" }], next: null, keepDays: 30 },
      { records: [{ ...record(0), time: -1 }], next: null, keepDays: 30 }, { records: [{ ...record(0), text: 5 }], next: null, keepDays: 30 },
      { records: [record(0), record(1), record(2)], next: null, keepDays: 30 }, { records: [], next: -3, keepDays: 30 },
      { records: [], next: 1.5, keepDays: 30 }, "x", null, [],
    ];
    for (const answer of bad) {
      expect(() => parseMessageLogPage(answer, 2), JSON.stringify(answer)).toThrow();
      const view = await messageLogController({ page: async () => answer as never }, 2).first();
      expect(view).toMatchObject({ records: [], failed: true, hasNext: false });
    }
    const refused = await messageLogController({ page: async () => { throw new Error("x"); } }).first();
    expect(refused.failed).toBe(true);
  });

  it("asks only for a page inside the bounds the policy states", () => {
    expect(messageLogRequest(0, 50)).toEqual({ type: "admin/messageLog", after: 0, limit: 50 });
    for (const [after, limit] of [[-1, 50], [0, 0], [0, 201], [1.5, 50], [0, 1.5], [Number.NaN, 50]]) {
      expect(() => messageLogRequest(after, limit), `${after},${limit}`).toThrow();
    }
  });

  it("renders a record as text, never as markup", () => {
    const html = render(h(MessageLogPage, { source: log(0), initial: {
      records: [{ time: 1_000, direction: "in", chat: "kakao:K1", sender: "K1", text: "<img src=x onerror=alert(1)>" }],
      keepDays: 30, hasPrevious: false, hasNext: true, failed: false } }));
    expect(html).toContain("&lt;img src=x onerror=alert(1)&gt;");
    expect(html).not.toContain("<img");
    expect(html).toContain("kakao:K1");
    expect(html).toContain("Older page");
    expect(html).toMatch(/<button disabled="">Newer page<\/button>/);
  });

  it("is a navigable area of the primary, and only there, and only when the host offers the log", () => {
    const base = mockPrimary();
    const offered: AdminTransport = { ...base, messageLog: async () => ({ records: [], next: null, keepDays: 30 }) };
    const primary = offered.nodes.find(node => node.id === offered.primary)!;
    const member = offered.nodes.find(node => node.id !== offered.primary)!;
    const page = (transport: AdminTransport, node: typeof primary) => render(h(AdminPage, { area: "messageLog", node, session: admin, transport, openJob: noop }));
    expect(page(offered, primary)).toContain("<h2>Message log</h2>");
    expect(page(offered, member)).toContain("read on the primary node");
    expect(page(offered, member)).not.toContain("<h2>Message log</h2>");
    expect(page(base, primary)).toContain("offers no actions");
    const layout = render(h(AdminLayout, { session: admin, transport: offered, modes: null, phone: false }));
    expect(layout).toContain(">Message log</button>");
  });

  it("the production transport reads pages through the admin message and refuses a failed or malformed one", async () => {
    const seen: Record<string, unknown>[] = [];
    let reply: { status: number; body: unknown } = { status: 200, body: { records: [record(0)], next: null, keepDays: 30 } };
    const prod = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: { primary: "p", nodes: [{ id: "p", name: "P", state: "online" }] } };
      if (message.type === "admin/catalogue") return { status: 200, body: { actions: {} } };
      seen.push(message);
      return reply;
    }, true);
    expect(await prod.messageLog!(0, 50)).toEqual({ records: [record(0)], next: null, keepDays: 30 });
    expect(seen).toEqual([{ type: "admin/messageLog", after: 0, limit: 50 }]);
    await expect(prod.messageLog!(0, 1000)).rejects.toThrow();
    expect(seen).toHaveLength(1);
    reply = { status: 404, body: null };
    await expect(prod.messageLog!(0, 50)).rejects.toThrow();
  });
});
