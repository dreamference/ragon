import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { AdminLayout, AdminPage } from "../../AdminShell";
import { areas } from "../../english";
import { connectAdmin, webAdminMessage } from "../../production";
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

/** Whether each of the two paging buttons can be pressed. */
const states = (html: string) => Object.fromEntries(["older", "newer"].map(name =>
  [name, !new RegExp(`<button[^>]*data-admin-control="message-log\\.${name}"[^>]*>`).exec(html)![0].includes("disabled")]));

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

  it("offers Newer from the oldest dated page and Older from the newest", async () => {
    const source = log(2);
    const controller = messageLogController(source, 1);
    const markup = (initial: Awaited<ReturnType<typeof controller.first>>) => render(h(MessageLogPage, { source, initial }));
    const first = markup(await controller.first());
    expect(first).toContain('dateTime="1970-01-01T00:16:40.000Z"');
    expect(states(first)).toEqual({ older: false, newer: true });
    const second = markup(await controller.forward());
    expect(second).toContain('dateTime="1970-01-01T00:16:41.000Z"');
    expect(states(second)).toEqual({ older: true, newer: false });
    expect(markup(await controller.back())).toBe(first);
  });

  it("retains a bounded previous-page history on a long traversal", async () => {
    const source = log(132);
    const controller = messageLogController(source, 1);
    let view = await controller.first();
    while (view.hasNext) view = await controller.forward();
    let back = 0;
    while (view.hasPrevious) {
      view = await controller.back();
      back++;
    }
    expect(back).toBe(128);
    expect(view.records[0].text).toBe("m3");
  });

  it("refuses a cursor that repeats or goes backwards", async () => {
    for (const cursor of [0, 1]) {
      const source = { page: async (after: number) => ({ records: [], next: after === 0 ? 2 : cursor, keepDays: 30 }) };
      const controller = messageLogController(source);
      await controller.first();
      expect(await controller.forward()).toMatchObject({ failed: true, records: [], hasNext: false });
    }
  });

  it("shows nothing from an answer that is malformed or longer than the page", async () => {
    const bad: unknown[] = [
      { records: [], next: null }, { records: [{ ...record(0), direction: "sideways" }], next: null, keepDays: 30 },
      { records: [{ ...record(0), time: -1 }], next: null, keepDays: 30 }, { records: [{ ...record(0), text: 5 }], next: null, keepDays: 30 },
      { records: [record(0), record(1), record(2)], next: null, keepDays: 30 }, { records: [], next: -3, keepDays: 30 },
      { records: [], next: 1.5, keepDays: 30 }, { records: [], next: null, keepDays: 31 },
      ...[{ time: 8_640_000_000_001 }, { chat: "x".repeat(1025) }, { sender: "x".repeat(1025) }, { text: "x".repeat(16001) }]
        .map(fields => ({ records: [{ ...record(0), ...fields }], next: null, keepDays: 30 })), "x", null, [],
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
    expect(messageLogRequest("p", 0, 50)).toEqual({ type: "admin/v1/messageLog", node: "p", after: 0, limit: 50 });
    for (const [after, limit] of [[-1, 50], [0, 0], [0, 201], [1.5, 50], [0, 1.5], [Number.NaN, 50]]) {
      expect(() => messageLogRequest("p", after, limit), `${after},${limit}`).toThrow();
    }
  });

  it("renders a record as text, never as markup", () => {
    const html = render(h(MessageLogPage, { source: log(0), initial: {
      records: [{ time: 1_000, direction: "in", chat: "kakao:K1", sender: "K1", text: "<img src=x onerror=alert(1)>" }],
      keepDays: 30, hasPrevious: false, hasNext: true, failed: false } }));
    expect(html).toContain("&lt;img src=x onerror=alert(1)&gt;");
    expect(html).not.toContain("<img");
    expect(html).toContain("kakao:K1");
    expect(states(html)).toEqual({ older: false, newer: true });
  });

  it("shows a stranger's text without control characters or direction overrides", () => {
    const hostile = "a\u001b[2J\u0007b\u007fc\u0085d\u009be\u202ef\u202cg\u2066h\u2069i";
    const row = (fields: object) => render(h(MessageLogPage, { source: log(0), initial: {
      records: [{ time: 1_000, direction: "in", chat: "wecom:u", sender: "u", text: "t", ...fields }],
      keepDays: 30, hasPrevious: false, hasNext: false, failed: false } }));
    for (const field of ["chat", "sender", "text"]) {
      const html = row({ [field]: `${hostile}\n\tj` });
      // eslint-disable-next-line no-control-regex
      expect(html, field).not.toMatch(/[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/);
      expect(html, field).toContain("cdefghi");
    }
    expect(row({ text: "one\n\ttwo" })).toContain("<bdi>one\n\ttwo</bdi>");
    expect(row({ sender: "\u5f20\u4e09 \u0645\u0631\u062d\u0628\u0627" })).toContain("\u5f20\u4e09 \u0645\u0631\u062d\u0628\u0627");
  });

  it("is a section of the fleet audit log for an admin, and only while the primary offers the log", () => {
    const base = mockPrimary();
    const offered: AdminTransport = { ...base, messageLogOn: () => true, messageLog: async () => ({ records: [], next: null, keepDays: 30 }) };
    const page = (transport: AdminTransport, session = admin) =>
      render(h(AdminPage, { area: "audit", node: transport.nodes[0], session, transport, openJob: noop }));
    expect(page(offered)).toContain('data-admin-section="message-log"');
    expect(page(base)).not.toContain("message-log");
    expect(page({ ...offered, messageLogOn: () => false })).not.toContain("message-log");
    expect(page(offered, { ...admin, role: "user" })).not.toContain("message-log");
    const layout = render(h(AdminLayout, { session: admin, transport: offered, modes: null, phone: false, initialArea: "audit" }));
    expect(layout).toContain(areas.audit);
    expect(layout).toContain("<h2>Message log</h2>");
  });

  it("reads the switch from the primary's answer, and pages through the admin message", async () => {
    const seen: Record<string, unknown>[] = [];
    let reply: { status: number; body: unknown } = { status: 200, body: { records: [record(0)], next: null, keepDays: 30 } };
    const connect = (messageLog: unknown) => connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: { primary: "p", nodes: [{ id: "p", name: "P", state: "online" }], ...(messageLog !== undefined && { messageLog }) } };
      if (message.type === "admin/catalogue") return { status: 200, body: { actions: {}, messages: {} } };
      seen.push(message);
      return reply;
    }, true);
    for (const said of [undefined, false, "true", 1]) expect((await connect(said)).messageLogOn!(), String(said)).toBe(false);
    const on = await connect(true);
    expect(on.messageLogOn!()).toBe(true);
    seen.length = 0;
    expect(await on.messageLog!(0, 50)).toEqual({ records: [record(0)], next: null, keepDays: 30 });
    expect(seen).toEqual([{ type: "admin/v1/messageLog", node: "p", after: 0, limit: 50 }]);
    await expect(on.messageLog!(0, 1000)).rejects.toThrow();
    expect(seen).toHaveLength(1);
    reply = { status: 404, body: null };
    await expect(on.messageLog!(0, 50)).rejects.toThrow();
  });

  it("asks the page's own server with a GET, in the browser", async () => {
    vi.stubGlobal("localStorage", { getItem: () => null });
    const fetched = vi.fn(async () => Response.json({ records: [], next: null, keepDays: 30 }));
    vi.stubGlobal("fetch", fetched);
    try {
      expect(await webAdminMessage(messageLogRequest("p", 4096, 50))).toMatchObject({ status: 200, body: { keepDays: 30 } });
      expect(fetched).toHaveBeenCalledExactlyOnceWith("/api/admin/v1/nodes/p/message-log?after=4096&limit=50", expect.objectContaining({ method: "GET", credentials: "same-origin" }));
    } finally { vi.unstubAllGlobals(); }
  });
});
