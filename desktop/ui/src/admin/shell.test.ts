import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminLayout, AdminPage, ModeSwitch } from "./AdminShell";
import { Confirmation, Once } from "./ActionForm";
import { areas, type Area } from "./english";
import { canAdmin, mockPrimary, type Session } from "./transport";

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
        for (const action of entries) {
          expect(html).toContain(action.label);
          expect(html).toContain("Show command");
        }
        if (!entries.length && area !== "jobs") expect(html).toContain("This node offers no actions in this area.");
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
    const request = { node: primary.primary, action: "node.user.reset", inputs: { name: "sample-account" } };
    const proof = await primary.stepUp(request, "sample");
    await expect(primary.run({ ...request, inputs: { name: "other" } }, proof)).rejects.toThrow();
    const bound = await primary.stepUp(request, "sample");
    expect((await primary.run(request, bound)).once).toBeDefined();
    await expect(primary.run(request, bound)).rejects.toThrow();
    expect(primary.jobs(request.node)).toEqual([]);
  });
});
