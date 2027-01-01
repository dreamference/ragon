import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminConnecting, AdminConnection, AdminLayout, AdminPage, ModeSwitch } from "./AdminShell";
import { Confirmation, Once, submit } from "./ActionForm";
import { areas, type Area } from "./english";
import { transportAudit } from "./pages/audit/auditTransport";
import { loadEnergy, saveQuietHours } from "./pages/energy/energy";
import { connectAdmin } from "./production";
import { adminOnlyInBrowser, canAdmin, mockPrimary, needsStepUp, type Session } from "./transport";

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };
const noop = () => {};

it.each(["Windows", "macOS"])("T27 exposes the grey reason from a %s member", async platform => {
  const reason = `This node runs ${platform}; long actions run as jobs, which need Linux for now.`;
  const transport = await connectAdmin(async ({ type, node }) => {
    if (type === "admin/nodes") {
      return { status: 200, body: { primary: "primary", nodes: [
        { id: "primary", name: "Primary" }, { id: "member", name: platform },
      ] } };
    }
    if (type === "admin/catalogue") {
      return { status: 200, body: { actions: { "model.download": { risk: "risky" } } } };
    }
    expect(type).toBe("admin/run");
    expect(node).toBe("member");
    return { status: 200, body: { ok: false, result: { ok: false, greyed: true, reason } } };
  }, false);
  expect(await submit(transport, { node: "member", action: "model.download", inputs: {} }))
    .toEqual({ summary: reason, greyed: true });
  expect(transport.jobs("member")).toEqual([]);
});

it("explains the missing Windows node identity before opening Admin", async () => {
  const reason = "This Windows Web home has no node identity. Open Admin on the node's Web service.";
  const failure = await connectAdmin(async ({ type }) => type === "admin/nodes"
    ? { status: 503, body: { refused: "node_identity_missing", error: reason } }
    : { status: 200, body: { actions: {} } }, false).catch((error: unknown) => error);
  const props = { failed: true, modes: null, failure };
  const page = render(h(AdminConnecting, props));
  expect(page).toContain("This Windows Web home has no node identity.");
  expect(page).not.toContain("Primary unreachable");
});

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
        const heading = area === "dashboard" ? "Fleet overview" : area === "audit" ? "Fleet audit log" : area === "keys" ? label : area === "usage" ? "Fleet usage" : area === "traces" ? "Traces" : `${label} on ${node.name}`;
        expect(html).toContain(`<h1>${heading}</h1>`);
        expect(html.match(/<h1>/g)).toHaveLength(1);
        if (area === "server") {
          expect(html).toContain("<h2>Model Server</h2>");
          expect(html).toContain("<b>Restart server</b> <output>ragon-admin server stop");
          continue;
        }
        if (area === "forge") {
          expect(html).not.toContain(`<h2>Forge · ${node.name}</h2>`);
          expect(html).toContain("Turn on Forge");
          expect(html).toContain("Turn off Forge");
          expect(html).toContain("Show command");
          continue;
        }
        if (area === "settings") {
          expect(html).toContain("Enable Developer area");
          continue;
        }
        if (area === "developer") {
          expect(html).toContain("Area unavailable");
          const enabledHtml = render(
            h(AdminPage, { area, node, session: admin, transport, openJob: noop, developerEnabled: true }),
          );
          expect(enabledHtml).not.toContain(`<h2>Developer · ${node.name}</h2>`);
          expect(enabledHtml).toContain("Show command");
          continue;
        }
        if (area === "host") {
          expect(html).toContain(`<h2>Health checks</h2>`);
          expect(html).toContain("Check this node");
          expect(html).toContain("Make a support bundle");
          expect(html).toContain("Show command");
          continue;
        }
        if (area === "sidecars") {
          expect(html).toContain(`<h2>Air-gap mode · ${node.name}</h2>`);
          expect(html).toContain("<h3>SearXNG search</h3>");
          expect(html).toContain("<h3>Voice transcription</h3>");
          expect(html).toContain("Show command");
          continue;
        }
        if (area === "keys") {
          expect(html).toContain(`<h2>TLS certificates · ${node.name}</h2>`);
          expect(html).toContain("<h2>API keys · Primary</h2>");
          expect(html).toContain("Renew certificate");
          expect(html).toContain("Revoke certificate");
          continue;
        }
        const entries = transport.catalogue(node.id).filter(action => action.area === area);
        for (const action of area === "energy" ? [] : entries) {
          expect(html).toContain(action.label);
          expect(html).toContain("Show command");
        }
        if (!entries.length && area !== "jobs" && area !== "audit" && area !== "energy" && area !== "labs") expect(html).toContain("Area unavailable");
      }
    }
  });

  it("starts the phone layout on Dashboard with the menu collapsed", () => {
    const html = render(h(AdminLayout, { session: admin, modes: null, transport: mockPrimary(), phone: true }));
    expect(html).toMatch(/<button[^>]+aria-expanded="false"[^>]+data-admin-control="areas-open"[^>]*>Areas<\/button>/);
    expect(html).not.toContain('data-admin-control="area-dashboard"');
    expect(html).not.toContain('class="admin-dialog admin-areas-drawer"');
    expect(html).toContain('data-admin-control="palette-open"');
    expect(html).toContain("Target node");
    expect(html).toContain("Fleet overview");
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

it.fails.each([null, "outside-the-inventory"])("bug #4231: Admin reports an unknown primary (%s)", async primary => {
  const transport = await connectAdmin(async ({ type }) => type === "admin/nodes"
    ? { status: 200, body: { primary, nodes: [{ id: "n", name: "Node One" }] } }
    : { status: 200, body: { actions: {} } }, false);
  const props = { node: transport.nodes[0], session: admin, transport, openJob: noop };
  const dashboard = render(h(AdminPage, { ...props, area: "dashboard" }));
  const nodes = render(h(AdminPage, { ...props, area: "nodes" }));
  const audit = render(h(AdminPage, { ...props, area: "audit" }));

  expect(dashboard).toContain("Node One");
  expect.soft(dashboard).not.toContain("<span>Primary ·");
  expect.soft(nodes).toContain("does not say which node is the primary");
  expect.soft(audit).toContain("does not say which node is the primary");
  expect.soft(audit).not.toContain('data-admin-control="audit.search"');
});

describe("A21 audit area wiring", () => {
  const transport = mockPrimary();
  const node = transport.nodes[0];
  it("puts the Audit page into the audit area only", () => {
    const audit = render(h(AdminPage, { area: "audit", node, session: admin, transport, openJob: noop }));
    expect(audit).toContain("<h1>Fleet audit log</h1>");
    expect(audit).toContain("Export all events in period");
    expect(render(h(AdminPage, { area: "server", node, session: admin, transport, openJob: noop }))).not.toContain("Export all events in period");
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

  it("applies an audit action fragment without submitting it as a catalogue ID", async () => {
    const calls: unknown[][] = [];
    const source = transportAudit({ ...transport, read: async (...args: Parameters<typeof transport.read>) => {
      calls.push(args);
      return transport.read(...args);
    } }, node.id);
    const query = { from: "2026-12-01", to: "2026-12-02", result: "any" as const };
    const filtered = await source.search({ ...query, action: "node.user" });
    expect(filtered).toHaveLength(2);
    expect(filtered.every(line => line.what.includes("node.user"))).toBe(true);
    expect(calls[0]).toEqual([node.id, "audit.search", query]);
    await source.search({ ...query, action: "server.stop" });
    expect(calls[1]).toEqual([node.id, "audit.search", { ...query, action: "server.stop" }]);
  });
  it("reads the documented { items } and the run { events } answers, naming the operation from `action` (C10b, F11)", async () => {
    const event = { id: "audit-0", when: "2026-12-17T21:14:06Z", who: "a", action: "server.start", node: "n1", result: "ok", via: "page" };
    const query = { from: "2026-12-01", to: "2026-12-19", result: "any" as const };
    const at = (answer: unknown) => transportAudit({ ...transport, read: async () => answer }, node.id);
    const want = [{ when: event.when, who: "a", what: "server.start", node: "n1", result: "ok", via: "page" }];
    expect(await at({ items: [event], nextPageToken: null }).search(query)).toEqual(want);
    expect(await at({ events: [event] }).search(query)).toEqual(want);
    expect(await at({ items: [event] }).exportLines(query.from, query.to)).toEqual(want);
  });
  it("rejects a malformed answer and strips extra fields", async () => {
    const odd = (answer: unknown) => transportAudit({ ...transport, read: async () => answer }, node.id);
    await expect(odd({}).search({ from: "2026-12-01", to: "2026-12-01", result: "any" })).rejects.toThrow();
    await expect(odd([{ when: "x" }]).exportLines("2026-12-01", "2026-12-01")).rejects.toThrow();
    const extra = { when: "w", who: "a", what: "b", node: "primary", result: "ok", via: "page", secret: "s" };
    expect(await odd([extra]).exportLines("2026-12-01", "2026-12-01")).toEqual([{ when: "w", who: "a", what: "b", node: "primary", result: "ok", via: "page" }]);
  });
});

describe("A56 energy area wiring", () => {
  it("mounts EnergyPage for the selected node in AdminLayout and lists both Energy actions", () => {
    const transport = mockPrimary();
    for (const node of transport.nodes) {
      expect(transport.catalogue(node.id).filter(a => a.area === "energy").map(a => a.id)).toEqual(["energy.show", "quiet-hours.set"]);
      expect(transport.picks(node.id, "node.list")).toEqual(["primary", "member"]);
      const html = render(h(AdminLayout, {
        session: admin, transport, modes: null, phone: false, initialArea: "energy", initialNode: node.id,
      }));
      expect(html.match(/<a[^>]*aria-current="page"[^>]*>(.*?)<\/a>/)?.[1]).toMatch(/<\/svg>Energy$/);
      expect(html).toContain(`<h1>Energy on ${node.name}</h1>`);
      expect(html).toContain("Background quiet hours");
      expect(html).toContain("Quiet hours (UTC)");
      expect(html).toContain("From (HH:MM)");
      expect(html).toContain("To (HH:MM)");
      expect(html).toContain("Save quiet hours");
      expect(html).toContain("Clear quiet hours");
      expect(html).not.toContain("Area unavailable");
    }
    expect(render(h(AdminPage, { area: "monitor", node: transport.nodes[0], session: admin, transport, openJob: noop })))
      .not.toContain("Background quiet hours");
    expect(render(h(AdminPage, {
      area: "energy", node: { ...transport.nodes[1], state: "offline" }, session: admin, transport, openJob: noop,
    }))).toContain("The selected node is offline.");
  });

  it("loads, sets and clears quiet hours per node on mockPrimary", async () => {
    const transport = mockPrimary({ overlay: true });
    const initial = await loadEnergy(transport, "primary", "24h");
    expect(initial.quietHours).toBeNull();
    expect(initial.telemetry?.current).toEqual({ at: 1_764_806_400, watts: 48, celsius: 44 });
    expect(await saveQuietHours(transport, "primary", { from: "22:00", to: "06:00" }))
      .toBe("Background quiet hours set to 22:00-06:00 UTC. To undo, use Clear quiet hours.");
    expect((await loadEnergy(transport, "primary", "7d")).quietHours).toEqual({ from: "22:00", to: "06:00" });
    expect((await loadEnergy(transport, "member", "24h")).quietHours).toBeNull();
    expect(await saveQuietHours(transport, "primary", { from: "23:00", to: "05:00" }))
      .toBe("Background quiet hours set to 23:00-05:00 UTC. To undo, set 22:00-06:00 UTC.");
    expect(await saveQuietHours(transport, "primary", null))
      .toBe("Background quiet hours are off. To undo, set 23:00-05:00 UTC.");
    expect((await loadEnergy(transport, "primary", "24h")).quietHours).toBeNull();
    await expect(transport.run({ node: "primary", action: "energy.show", inputs: { node: "member", period: "24h" } })).rejects.toThrow();
    await expect(transport.run({ node: "primary", action: "quiet-hours.set", inputs: { node: "primary", from: "25:00", to: "06:00" } })).rejects.toThrow();
  });

  it("retains, updates and clears quiet hours during a telemetry outage", async () => {
    const transport = mockPrimary({
      energy: { primary: { quietHours: { from: "22:00", to: "06:00" }, telemetryUnavailable: true } },
    });
    expect(await loadEnergy(transport, "primary", "24h")).toEqual({
      telemetry: null, telemetryUnavailable: true, quietHours: { from: "22:00", to: "06:00" },
      unavailableReason: "Power and temperature readings are unavailable on this node.", quietHoursUnavailable: false,
    });
    expect(await saveQuietHours(transport, "primary", { from: "21:30", to: "05:30" }))
      .toBe("Background quiet hours set to 21:30-05:30 UTC. To undo, set 22:00-06:00 UTC.");
    expect(await loadEnergy(transport, "primary", "24h")).toEqual({
      telemetry: null, telemetryUnavailable: true, quietHours: { from: "21:30", to: "05:30" },
      unavailableReason: "Power and temperature readings are unavailable on this node.", quietHoursUnavailable: false,
    });
    expect(await saveQuietHours(transport, "primary", null))
      .toBe("Background quiet hours are off. To undo, set 21:30-05:30 UTC.");
    expect(await loadEnergy(transport, "primary", "24h")).toEqual({
      telemetry: null, telemetryUnavailable: true, quietHours: null,
      unavailableReason: "Power and temperature readings are unavailable on this node.", quietHoursUnavailable: false,
    });
  });
});

describe("A27 model server production projection", () => {
  it("projects selected-node status and server.logs reads while keeping lifecycle controls gated", async () => {
    const seen: Array<{ node?: unknown; action?: unknown; inputs?: unknown }> = [];
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return { status: 200, body: { primary: "primary", nodes: [
          { id: "primary", name: "Primary", state: "online" },
          { id: "member", name: "Member", state: "online" },
        ] } };
      }
      if (message.type === "admin/catalogue") {
        return { status: 200, body: { actions: {
          "status": { risk: "read" },
          "server.logs": { risk: "read" },
          "server.start": { risk: "risky", long: true, root: "helper", cuts: true },
          "server.stop": { risk: "risky", long: true, root: "none", cuts: true },
        } } };
      }
      seen.push({ node: message.node, action: message.action, inputs: message.inputs });
      if (message.action === "status") {
        return { status: 200, body: { ok: true, risk: "read", result: { ok: true, fields: {
          port: 8000, health: "ok", sessions: 2, queue: 0, kv_pages_free: 256, kv_pages_total: 1024,
        } } } };
      }
      return { status: 200, body: { ok: true, risk: "read", result: { ok: true, fields: { events: ["start", "oom"] } } } };
    }, true);
    expect(await transport.read("member", "status", {})).toEqual({
      port: 8000, health: "ok", sessions: 2, queue: 0, kv_pages_free: 256, kv_pages_total: 1024,
    });
    expect(await transport.read("member", "server.logs", { lines: 30 })).toEqual({ events: ["start", "oom"] });
    expect(seen).toEqual([
      { node: "member", action: "status", inputs: {} },
      { node: "member", action: "server.logs", inputs: { lines: 30 } },
    ]);
    expect(transport.catalogue("member").map(action => action.id)).toEqual(["server.start", "server.stop"]);
    // Before the first status answer the port is not known, so Stop is still off.
    const html = render(h(AdminPage, {
      area: "server", node: transport.nodes[1], session: admin, transport, openJob: noop,
    }));
    expect(html).toContain("<dt>Session holders</dt><dd>Unavailable</dd>");
    // The web server refuses `server.start`: the page says what to type, with no button for it.
    expect(html).toContain("<b>Start server</b> <output>ragon-admin server start</output>");
    expect(html).toContain("<b>Restart server</b> <output>ragon-admin server stop &amp;&amp; ragon-admin server start</output>");
    expect(html).toContain("Type the command in a terminal on Member.");
    expect(html).not.toMatch(/<button[^>]*>(Start|Restart) server</);
    expect(html).toContain('<button disabled="">Stop server</button>');
    expect(html).toContain("Server lifecycle jobs are unavailable on this node.");
  });
});

describe("A52 Forge mount in AdminPage", () => {
  it("mounts the Forge card when forge.status and forge.storage are in the catalogue and falls back when absent", async () => {
    const withForge = mockPrimary();
    const mounted = render(h(AdminPage, {
      area: "forge", node: withForge.nodes[0], session: admin, transport: withForge, openJob: noop,
    }));
    expect(mounted).toContain("Forge on Primary");
    expect(mounted).not.toContain("Forge · Primary");
    expect(mounted).toContain("Turn on Forge");
    expect(mounted).toContain("Turn off Forge");

    const withoutForge = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online" }] } };
      }
      return { status: 200, body: { actions: { status: { risk: "read" } } } };
    }, true);
    const fallback = render(h(AdminPage, {
      area: "forge", node: withoutForge.nodes[0], session: admin, transport: withoutForge, openJob: noop,
    }));
    expect(fallback).toContain("Area unavailable");
  });
});

describe("A55 Developer mount in AdminShell", () => {
  it("keeps Developer hidden until switched on in Settings and hides both on nodes lacking source", () => {
    const mixed = mockPrimary({ developer: { member: { hasSource: false } } });
    const offHtml = render(h(AdminLayout, { session: admin, modes: null, transport: mixed, phone: false }));
    expect(offHtml).not.toContain(">Developer</a>");

    const primaryOn = render(
      h(AdminLayout, { session: admin, modes: null, transport: mixed, phone: false, initialDeveloper: true }),
    );
    expect(primaryOn).toContain(">Developer</a>");

    const memberOn = render(
      h(AdminLayout, {
        session: admin,
        modes: null,
        transport: mixed,
        phone: false,
        initialNode: "member",
        initialDeveloper: true,
        initialArea: "developer",
      }),
    );
    expect(memberOn).not.toContain(">Developer</a>");
    expect(memberOn).toContain("Fleet overview");
  });
});

describe("A44 Host mount in AdminPage", () => {
  it("mounts HostPage when host.check or diag.bundle is catalogued and preserves earlier mounts", async () => {
    const transport = mockPrimary();
    const hostHtml = render(h(AdminPage, {
      area: "host", node: transport.nodes[0], session: admin, transport, openJob: noop,
    }));
    expect(hostHtml).toContain("Host on Primary");
    expect(hostHtml).toContain("Check this node");
    expect(hostHtml).toContain("Make a support bundle");
    expect(hostHtml).toContain("Root helper");

    const withoutHost = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online" }] } };
      }
      return { status: 200, body: { actions: { "dashboard.summary": { risk: "read" } } } };
    }, true);
    const fallback = render(h(AdminPage, {
      area: "host", node: withoutHost.nodes[0], session: admin, transport: withoutHost, openJob: noop,
    }));
    expect(fallback).toContain("Area unavailable");
  });
});

describe("A51 Sidecars and air-gap mount in AdminPage", () => {
  it("mounts SidecarsPage when sidecars actions are catalogued and falls back when absent", async () => {
    const transport = mockPrimary();
    const html = render(h(AdminPage, {
      area: "sidecars", node: transport.nodes[0], session: admin, transport, openJob: noop,
    }));
    expect(html).toContain("Sidecars on Primary");
    expect(html).toContain("Air-gap mode · Primary");
    expect(html).toContain("Turn on air-gap");
    expect(html).toContain("<h3>SearXNG search</h3>");
    expect(html).toContain("<h3>Google service</h3>");
    expect(html).toContain("<h3>Image search</h3>");
    expect(html).toContain("<h3>Voice transcription</h3>");
    expect(html).toContain("<h3>Ragon app-server daemon</h3>");
    expect(html).toContain("<h3>Code index (`ragon-code`)</h3>");
    expect(html).toContain("<h3>Local file index (`ragon-docs`)</h3>");
    expect(html).toContain("<h3>Desktop app</h3>");

    const withoutSidecars = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online" }] } };
      }
      return { status: 200, body: { actions: { "dashboard.summary": { risk: "read" } } } };
    }, true);
    const fallback = render(h(AdminPage, {
      area: "sidecars", node: withoutSidecars.nodes[0], session: admin, transport: withoutSidecars, openJob: noop,
    }));
    expect(fallback).toContain("Area unavailable");
  });
});

describe("A53 Keys and certificates mount in AdminPage", () => {
  it("mounts KeysPage across online and offline nodes when cert.list is catalogued and falls back when absent", async () => {
    const transport = mockPrimary();
    const primaryHtml = render(h(AdminPage, {
      area: "keys", node: transport.nodes[0], session: admin, transport, openJob: noop,
    }));
    expect(primaryHtml).toContain("<h1>Keys and certificates</h1>");
    expect(primaryHtml).toContain("TLS certificates · Primary");
    expect(primaryHtml).toContain("API keys");
    expect(primaryHtml).toContain("Certificate renewal and revocation are unavailable");

    const offlineHtml = render(h(AdminPage, {
      area: "keys",
      node: { ...transport.nodes[1], state: "offline" },
      session: admin,
      transport,
      openJob: noop,
    }));
    expect(offlineHtml).toContain("TLS certificates · Member");
    expect(offlineHtml).toContain("API keys");

    const withoutKeys = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online" }] } };
      }
      return { status: 200, body: { actions: { "dashboard.summary": { risk: "read" } } } };
    }, true);
    const fallback = render(h(AdminPage, {
      area: "keys", node: withoutKeys.nodes[0], session: admin, transport: withoutKeys, openJob: noop,
    }));
    expect(fallback).toContain("Area unavailable");
  });
});

it("shows messenger group controls on the primary and refuses a stale member selection", async () => {
  const submitted: unknown[] = [];
  const transport = await connectAdmin(async message => {
    if (message.type === "admin/nodes") return { status: 200, body: { primary: "primary", nodes: [
      { id: "primary", name: "Primary" }, { id: "other", name: "Member" },
    ] } };
    if (message.type === "admin/catalogue") return { status: 200, body: {
      actions: { "chat.group.member-add": { risk: "risky" } },
    } };
    submitted.push(message);
    return { status: 200, body: { ok: true, result: { summary: "Named." } } };
  }, true);
  expect(transport.catalogue("primary").map(action => action.id)).toEqual(["chat.group.member-add"]);
  expect(transport.catalogue("other")).toEqual([]);
  const request = { node: "other", action: "chat.group.member-add",
    inputs: { messenger: "matrix", group: "matrix:!room", user: "member" } };
  await expect(transport.run(request)).rejects.toThrow();
  expect(submitted).toHaveLength(0);
  expect(await transport.run({ ...request, node: "primary" })).toEqual({ summary: "Named." });
  expect(submitted).toHaveLength(1);
});

it("gives a primary connection failure its own page heading", () => {
  expect(render(h(AdminConnection, { failed: true }))).toContain("<h1>Primary unreachable</h1>");
});

it("asks for the account's password in place of a retry when Admin only lacks its grant", () => {
  const signIn = async () => ({ ok: true as const });
  const asked = render(h(AdminConnecting, { failed: true, modes: null, retry: noop, state: { wants: "password", binding: "asked-1", account: "ada", node: "box" }, signIn }));
  expect(asked).toContain('type="password"');
  expect(asked).toContain("Your account password");
  expect(asked).not.toContain("Primary unreachable");
  // Not known is not "a password": the connection failure stands, with its retry.
  for (const state of [{ wants: null }, { wants: "unknown" as const, binding: "asked-1", account: "ada", node: "box" }, null]) {
    const failed = render(h(AdminConnecting, { failed: true, modes: null, retry: noop, state, signIn }));
    expect(failed).toContain("Primary unreachable");
    expect(failed).toContain("<button");
    expect(failed).not.toContain('type="password"');
  }
  const company = render(h(AdminConnecting, { failed: true, modes: null, retry: noop, state: { wants: "company", binding: "asked-1", account: "ada", node: "box" }, signIn }));
  expect(company).toContain("Admin does not open in the app for company accounts yet.");
  expect(company).not.toContain('type="password"');
});

it("says Admin of a node without accounts is opened in the browser on the node, not that the primary is unreachable (#845)", () => {
  const node: Session = { reachable: true, accounts: false, local: true, signedIn: false, user: null, role: null, apiKey: false };
  // The node says of itself: accounts off. Only the desktop app is told to look elsewhere.
  expect(canAdmin(node)).toBe(true);
  expect(adminOnlyInBrowser("electron", node)).toBe(true);
  expect(adminOnlyInBrowser("web", node)).toBe(false);
  expect(adminOnlyInBrowser("electron", { ...node, accounts: true, signedIn: true, user: "ada", role: "admin" })).toBe(false);
  // A node that does not answer is not "without accounts": it stays unreachable.
  expect(adminOnlyInBrowser("electron", { ...node, reachable: false })).toBe(false);
  expect(adminOnlyInBrowser("electron", null)).toBe(false);
  const shown = render(h(AdminConnecting, { failed: true, modes: null, browserOnly: true }));
  expect(shown).toContain("Admin of this node is opened in the browser on the node itself.");
  expect(shown).not.toContain("Primary unreachable");
  expect(shown).not.toContain("<button");
  expect(render(h(AdminConnecting, { failed: true, modes: null }))).toContain("Primary unreachable");
});

it("renders each offered catalogue family and retains conditional risk and target", async () => {
  const cases = { models: "model.list", nodes: "node.id", remote: "remote.status", messengers: "chat.status",
    updates: "update.check", monitor: "monitor.status", services: "services.restart", adapters: "adapter.install", mail: "index.status" } as const;
  const { POLICY } = await import("../../../shared/policy");
  const actions = Object.fromEntries(Object.values(cases).map(id => [id, POLICY.adminActions.actions[id]]));
  const transport = await connectAdmin(async msg => msg.type === "admin/nodes" ?
    { status: 200, body: { primary: "n", nodes: [{ id: "n", name: "Primary" }] } } : { status: 200, body: { actions } }, true);
  for (const [area, id] of Object.entries(cases)) {
    const action = transport.catalogue("n").find(a => a.id === id);
    expect(action?.area).toBe(area);
    expect(render(h(AdminPage, { area: area as Area, node: transport.nodes[0], transport, session: admin, openJob: noop }))).toContain(action!.label);
  }
  expect(transport.catalogue("n").find(a => a.id === "adapter.install")?.when?.({ thirdParty: true })).toBe("risky");
  expect(transport.catalogue("n").find(a => a.id === "adapter.install")?.effect("Primary", { name: "adapter" })).toContain("Name: adapter");
  expect(transport.catalogue("n").some(a => a.id === "node.remove")).toBe(false);
});

it.each([
  ["index.status", "Index status"],
  ["index", "Build the index"],
])("labels mail and indexing separately when only %s is offered", async (id, label) => {
  const { POLICY } = await import("../../../shared/policy");
  const transport = await connectAdmin(async msg => msg.type === "admin/nodes" ?
    { status: 200, body: { primary: "n", nodes: [{ id: "n", name: "Primary" }] } } :
    { status: 200, body: { actions: { [id]: POLICY.adminActions.actions[id] } } }, true);
  const html = render(h(AdminPage, { area: "mail", node: transport.nodes[0], transport, session: admin, openJob: noop }));
  expect(html).toMatch(/<h2>Mail<\/h2><p>No mail actions are available on this node\.<\/p>/);
  expect(html).toContain("<h2>Indexing</h2>");
  expect(html).toContain(`>${label}</button>`);
});

it("binds catalogue objects and destructive options into the confirmation and validates resolved inputs", async () => {
  const { POLICY } = await import("../../../shared/policy");
  const ids = ["node.remove", "node.migrate", "node.disable", "node.balancer.add", "adapter.install"];
  const actions = Object.fromEntries(ids.map(id => [id, POLICY.adminActions.actions[id]]));
  const transport = await connectAdmin(async msg => msg.type === "admin/nodes" ?
    { status: 200, body: { primary: "n", nodes: [{ id: "n", name: "Primary" }] } } :
    { status: 200, body: { actions } }, true);
  const offered = transport.catalogue("n"), node = transport.nodes[0];
  const remove = offered.find(a => a.id === "node.remove")!;
  expect(remove.catalogueForm?.target(node, { name: "member", wipe: true })).toBe("member");
  const { TypedActionConfirmation } = await import("./pages/developer/DeveloperPage");
  const dialog = render(h(TypedActionConfirmation, { action: remove, node, inputs: { name: "member", wipe: true },
    accounts: false, close: noop, confirm: noop }));
  expect(dialog).toContain("Name: member. Erase node data: Yes.");
  expect(dialog).toContain("Type Primary to confirm.");
  expect(dialog).toContain(">Remove node: member</button>");
  expect(dialog).not.toContain("Type member to confirm.");
  const migrate = offered.find(a => a.id === "node.migrate")!;
  const migration = render(h(TypedActionConfirmation, { action: migrate, node, inputs: { secondary: ["member"] },
    accounts: true, close: noop, confirm: noop }));
  expect(migration).toContain("Your connection to Primary will drop.");
  const disable = offered.find(a => a.id === "node.disable")!;
  expect(disable.catalogueForm?.target(node, {})).toBe("Primary");
  const adapter = offered.find(a => a.id === "adapter.install")!;
  expect(adapter.effect(node.name, { repo: "org/model", hfToken: "private-value" })).not.toContain("private-value");
  expect(adapter.catalogueForm?.validate({}, () => [])).toContain("Choose exactly one");
  expect(adapter.catalogueForm?.validate({ repo: "org/model", thirdParty: true }, () => [])).toBeNull();
  const view = render(h(AdminPage, { area: "nodes", node, session: admin, transport, openJob: noop }));
  expect(view).toContain('data-admin-control="node.balancer.add" disabled=""');
  expect(view).not.toContain("Show command");
});

it("labels single and multiple node choices while preserving their catalogue IDs", async () => {
  const { POLICY } = await import("../../../shared/policy");
  const { TypedActionConfirmation } = await import("./pages/developer/DeveloperPage");
  const primaryId = "00000000-0000-4000-8000-000000000001";
  const memberId = "00000000-0000-4000-8000-000000000002";
  const otherId = "00000000-0000-4000-8000-000000000003";
  const nodes = [{ id: primaryId, name: "Primary" }, { id: memberId, name: "East" }, { id: otherId, name: "West" }];
  const ids = ["node.remove", "node.migrate"];
  const actions = Object.fromEntries(ids.map(id => [id, POLICY.adminActions.actions[id]]));
  const transport = await connectAdmin(async msg => {
    if (msg.type === "admin/nodes") return { status: 200, body: { primary: primaryId, nodes } };
    if (msg.type === "admin/pick") return { status: 200, body: { items: [memberId, otherId] } };
    if (msg.type === "admin/run") {
      expect(msg.node).toBe(primaryId);
      expect(msg.action).toBe("node.remove");
      expect(msg.inputs).toEqual({ name: memberId, wipe: true });
      expect(msg.stepUp).toBe("Primary");
      return { status: 200, body: { ok: true, result: { summary: "Removed." } } };
    }
    return { status: 200, body: { actions } };
  }, false);
  await transport.fetchPicks!(primaryId, "node.list");
  const node = transport.nodes[0];
  const [remove, migrate] = ids.map(id => transport.catalogue(primaryId).find(action => action.id === id)!);
  const props = { node, accounts: false, close: noop, confirm: noop };
  const confirmation = render(h(TypedActionConfirmation, { ...props, action: remove, inputs: { name: memberId, wipe: true } }));
  expect(confirmation).toContain("Type Primary to confirm.");
  expect(confirmation).toContain("Name: East. Erase node data: Yes.");
  expect(confirmation).toContain(">Remove node: East</button>");
  expect(confirmation).not.toContain(memberId);
  await expect(submit(transport, { node: primaryId, action: remove.id, inputs: { name: memberId, wipe: true } }, node.name))
    .resolves.toMatchObject({ summary: "Removed." });
  const inputs = { secondary: [memberId, otherId] };
  const migration = render(h(TypedActionConfirmation, { ...props, action: migrate, inputs }));
  expect(migration).toContain("East, West.");
  expect(migration).toContain(">Migrate nodes: East, West</button>");
  expect(migration).toContain("Your connection to Primary will drop.");
  expect(migrate.catalogueForm?.validate(inputs, list => transport.picks(primaryId, list))).toBeNull();
  const view = render(h(AdminPage, { area: "nodes", node, transport, session: { ...admin, accounts: false }, openJob: noop }));
  expect(view).toContain(`<option value="${memberId}">East</option>`);
  expect(view).toContain(`value="${otherId}"/> West</label>`);
});

it("shows the serving certificate warning across admin pages and drops an oversized value", async () => {
  for (const warning of ["Certificate expired", "x".repeat(1025), null]) {
    const transport = await connectAdmin(async ({ type }) => type === "admin/nodes"
      ? { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary" }], publicCertificateWarning: warning } }
      : { status: 200, body: { actions: {} } }, false);
    for (const initialArea of ["jobs", "settings"] as const) {
      const html = render(h(AdminLayout, { session: admin, modes: null, transport, phone: false, initialArea }));
      expect(html.includes('class="public-cert-warning"')).toBe(warning === "Certificate expired");
      if (warning === "Certificate expired") expect(html).toContain(warning);
    }
  }
});

it("shows public sign-in failures and lockouts for the primary", async () => {
  const transport = await connectAdmin(async ({ type }) => type === "admin/nodes"
    ? { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary" }], publicSignInCounts: [7, 2] } }
    : { status: 200, body: { actions: {} } }, false);
  const html = render(h(AdminLayout, { session: admin, modes: null, transport, phone: false, initialArea: "nodes" }));
  expect(html).toContain("Last 24 hours: 7 failed sign-ins, 2 lockouts.");
});

it("says on every admin page that the node's page is on the internet, only while it is (PW-54)", async () => {
  for (const [publicPage, shown] of [["chat.example.org", true], [undefined, false], ["", false], ["Not a name", false], [`${"a".repeat(300)}.org`, false], [7, false]] as const) {
    const transport = await connectAdmin(async ({ type }) => type === "admin/nodes"
      ? { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary" }, { id: "east", name: "East" }], publicPage } }
      : { status: 200, body: { actions: {} } }, false);
    for (const initialArea of ["jobs", "settings", "nodes"] as const) {
      const html = render(h(AdminLayout, { session: admin, modes: null, transport, phone: false, initialArea }));
      expect(html.includes('class="public-page-notice"'), `${publicPage} ${initialArea}`).toBe(shown);
      if (!shown) continue;
      expect(html).toContain("is on the internet at chat.example.org");
      for (const exposed of ["sign-in page", "chat and work threads", "admin pages and Full Access", "ragon-admin web public disable"]) expect(html).toContain(exposed);
    }
  }
});
