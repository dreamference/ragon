import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminLayout, AdminPage, ModeSwitch } from "./AdminShell";
import { Confirmation, Once, submit } from "./ActionForm";
import { areas, type Area } from "./english";
import { transportAudit } from "./pages/audit/auditTransport";
import { canAdmin, mockPrimary, needsStepUp, type Session } from "./transport";

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };
const noop = () => {};

describe("T15 shared renderer", () => {
  it("keeps Admin out of the switch unless the host attests access", () => {
    for (const session of [null, { ...admin, role: "user" }, { ...admin, signedIn: false },
      { ...admin, apiKey: true }, { ...admin, reachable: false }, { ...admin, accounts: false }]) {
      expect(render(h(ModeSwitch, { view: "ask", admin: canAdmin(session), select: noop }))).not.toContain("Admin");
    }
    expect(canAdmin(admin)).toBe(true);
    expect(canAdmin({ ...admin, accounts: false, signedIn: false, local: true })).toBe(true);
  });

  it("renders the catalogue for every area and target", () => {
    const transport = mockPrimary();
    for (const node of transport.nodes) {
      for (const [id, label] of Object.entries(areas)) {
        const area = id as Area;
        const html = render(h(AdminPage, { area, node, session: admin, transport, openJob: noop }));
        expect(html).toContain(`<h1>${label} on ${node.name}</h1>`);
        const entries = transport.catalogue(node.id).filter(action => action.area === area);
        for (const action of area === "indexes" ? [] : entries) {
          expect(html).toContain(action.label);
          expect(html).toContain("Show command");
        }
        if (!entries.length && area !== "jobs" && area !== "audit" && area !== "indexes") expect(html).toContain("This node offers no actions in this area.");
      }
    }
  });

  it("starts the phone layout on Dashboard with the menu collapsed", () => {
    const html = render(h(AdminLayout, { session: admin, modes: null, transport: mockPrimary(), phone: true }));
    expect(html.match(/<aside>.*?<\/aside>/)?.[0]).toMatchInlineSnapshot(
      `"<aside><button class="admin-menu" aria-expanded="false">Areas</button></aside>"`
    );
    expect(html).toContain("Target node");
    expect(html).toContain("Dashboard on Primary");
  });

  it("names the effect, target, credential and once-only result", () => {
    const transport = mockPrimary();
    const node = transport.nodes[0];
    const action = transport.catalogue(node.id).find(entry => entry.risk === "danger")!;
    const props = { action, inputs: { name: "sample-account" }, node, accounts: true, confirm: noop, close: noop };
    expect(render(h(Confirmation, props))).toContain("Send a reset link for sample-account on Primary and sign this account out on every device.");
    expect(render(h(Confirmation, props))).toContain('type="password"');
    expect(render(h(Confirmation, { ...props, accounts: false }))).toContain("Type Primary to confirm.");
    expect(render(h(Once, { values: { Link: "sample-value" }, close: noop }))).toContain("Copy this value before closing.");
  });

  it("binds the mock proof once and keeps secret results out of jobs", async () => {
    const primary = mockPrimary();
    const request = { node: primary.primary, action: "node.user.invite", inputs: { role: "admin" } };
    const proof = await primary.stepUp(request, "sample");
    await expect(primary.run({ ...request, inputs: { role: "admin", note: "x" } }, proof)).rejects.toThrow();
    const bound = await primary.stepUp(request, "sample");
    const done = await primary.run(request, bound);
    expect(needsStepUp(done) ? undefined : done.once).toEqual({ "Invite link": "sample-invite-value" });
    await expect(primary.run(request, bound)).rejects.toThrow();
    expect(primary.jobs(request.node)).toEqual([]);
  });

  it("never hands the admin a reset link and gives a once answer only where the spec does", async () => {
    const primary = mockPrimary();
    const request = { node: primary.primary, action: "node.user.reset", inputs: { name: "sample-account" } };
    const done = await primary.run(request, await primary.stepUp(request, "sample"));
    expect(needsStepUp(done)).toBe(false);
    expect(JSON.stringify(done)).not.toMatch(/link[^ ]*value|sample-reset|"once"/i);
    const stop = { node: primary.primary, action: "server.stop", inputs: {} };
    expect(await primary.run(stop)).not.toHaveProperty("once");
  });

  it("T7 page case: the primary's stepUp required answer shows the password field and resends with the token", async () => {
    const transport = mockPrimary({ overlay: true });
    const node = transport.nodes[0];
    const action = transport.catalogue(node.id).find(entry => entry.id === "server.stop")!;
    const request = { node: node.id, action: action.id, inputs: {} };
    // The early dialog from the input risk (risky) asks for no password.
    const early = { action, inputs: {}, node, accounts: true, confirm: noop, close: noop };
    expect(render(h(Confirmation, early))).not.toContain('type="password"');
    // The primary decides: nothing ran, the page is told to ask.
    expect(await submit(transport, request)).toEqual({ stepUp: "required", risk: "risky" });
    expect(transport.jobs(node.id)).toEqual([]);
    expect(render(h(Confirmation, { ...early, stepUp: true }))).toContain('type="password"');
    // Resent with the proof it runs once.
    const sent = await submit(transport, request, "sample");
    expect(needsStepUp(sent)).toBe(false);
    expect(transport.jobs(node.id)).toHaveLength(1);
    // The same action on the LAN runs after the dialog alone.
    expect(needsStepUp(await submit(mockPrimary(), request))).toBe(false);
  });

  it("draws the early step-up dialog from the input risk", () => {
    const transport = mockPrimary();
    const node = transport.nodes[0];
    const invite = transport.catalogue(node.id).find(entry => entry.id === "node.user.invite")!;
    const props = { action: invite, node, accounts: true, confirm: noop, close: noop };
    expect(render(h(Confirmation, { ...props, inputs: { role: "user" } }))).not.toContain('type="password"');
    expect(render(h(Confirmation, { ...props, inputs: { role: "admin" } }))).toContain('type="password"');
  });
});

describe("A21 audit area wiring", () => {
  const transport = mockPrimary();
  const node = transport.nodes[0];
  it("puts the Audit page into the audit area only", () => {
    const audit = render(h(AdminPage, { area: "audit", node, session: admin, transport, openJob: noop }));
    expect(audit).toContain("<h1>Audit on Primary</h1>");
    expect(audit).toContain("Export period");
    expect(render(h(AdminPage, { area: "server", node, session: admin, transport, openJob: noop }))).not.toContain("Export period");
  });
  it("sends audit.search and audit.export through the transport read call", async () => {
    const calls: unknown[][] = [];
    const spy = { ...transport, read: async (...args: Parameters<typeof transport.read>) => { calls.push(args); return transport.read(...args); } };
    const source = transportAudit(spy, node.id);
    const found = await source.search({ from: "2026-12-01", to: "2026-12-01", result: "ok", who: "sample-admin" });
    expect(found.map(line => line.what)).toEqual(["server.stop"]);
    expect(calls[0]).toEqual([node.id, "audit.search", { from: "2026-12-01", to: "2026-12-01", result: "ok", who: "sample-admin" }]);
    expect(await source.exportLines("2026-12-01", "2026-12-02")).toHaveLength(4);
    expect(calls[1]).toEqual([node.id, "audit.export", { from: "2026-12-01", to: "2026-12-02" }]);
  });
  it("rejects a malformed answer and strips extra fields", async () => {
    const odd = (answer: unknown) => transportAudit({ ...transport, read: async () => answer }, node.id);
    await expect(odd({}).search({ from: "2026-12-01", to: "2026-12-01", result: "any" })).rejects.toThrow();
    await expect(odd([{ when: "x" }]).exportLines("2026-12-01", "2026-12-01")).rejects.toThrow();
    const extra = { when: "w", who: "a", what: "b", node: "primary", result: "ok", via: "page", secret: "s" };
    expect(await odd([extra]).exportLines("2026-12-01", "2026-12-01")).toEqual([{ when: "w", who: "a", what: "b", node: "primary", result: "ok", via: "page" }]);
  });
});

describe("A50 indexes area wiring", () => {
  const transport = mockPrimary();
  const node = transport.nodes[0];
  it("mounts the Indexes page through AdminShell's page with no folder choice", () => {
    const html = render(h(AdminPage, { area: "indexes", node, session: admin, transport, openJob: noop }));
    expect(html).toContain("<h1>Indexes on Primary</h1>");
    expect(html).toContain("Loading indexes…");
    expect(html).not.toMatch(/folder|directory|type="file"|name="dir"/i);
    expect(render(h(AdminPage, { area: "server", node, session: admin, transport, openJob: noop }))).not.toContain("Loading indexes");
  });
  it("answers the five index actions per node and starts the folderless re-index as a job", async () => {
    const member = transport.nodes[1].id;
    await transport.run({ node: member, action: "index.pause", inputs: {} });
    await transport.run({ node: member, action: "index.budget", inputs: { memory: 1024 } });
    const status = await transport.run({ node: member, action: "index.status", inputs: {} }) as unknown as { fields: unknown };
    expect(status.fields).toMatchObject({ paused: true, memoryMb: 1024 });
    await expect(transport.run({ node: member, action: "index", inputs: { force: true } })).rejects.toThrow();
    await transport.run({ node: member, action: "index.resume", inputs: {} });
    const answer = await transport.run({ node: member, action: "index", inputs: { force: true } });
    expect((answer as { job?: string }).job).toBeTruthy();
    expect((await transport.run({ node: node.id, action: "index.status", inputs: {} }) as unknown as { fields: unknown }).fields)
      .toMatchObject({ paused: false, memoryMb: 8192 });
  });
});
