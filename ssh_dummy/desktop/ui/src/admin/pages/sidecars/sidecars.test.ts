import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { connectAdmin } from "../../production";
import { mockPrimary, type Session } from "../../transport";
import { SidecarsPage, renderSidecarCard, sidecarPrimarySlot } from "./SidecarsPage";
import {
  describeSettings,
  formatAuditSummary,
  formatMemoryBytes,
  loadSidecars,
  parseAirgapSnapshot,
  SIDECAR_ORDER,
} from "./sidecars";

const admin: Session = {
  reachable: true,
  accounts: true,
  local: false,
  signedIn: true,
  user: "sample-account",
  role: "admin",
  apiKey: false,
};

describe("A51 Sidecars & Air-Gap model and page", () => {
  it("parses airgap.status fail-closed and strips secret or path-like settings", () => {
    const parsed = parseAirgapSnapshot({
      level: "unexpected",
      configured: "off",
      tier: "/home/user/config.toml",
      overrideTier: "environment",
      configWritable: true,
      lastAudit: {
        at: "2026-12-06T08:15:00Z",
        session: "web",
        verdict: "pass",
        problemCount: 0,
        problems: ["198.51.100.2:443"],
      },
      items: [
        {
          id: "google",
          running: true,
          enabled: true,
          state: "running",
          memoryBytes: 67_108_864,
          settings: {
            port: 8767,
            connectedAccounts: 2,
            accessToken: "YA29-SECRET",
            email: "person@example.org",
            configPath: "/home/user",
          },
        },
      ],
    });
    expect(parsed).not.toBeNull();
    expect(parsed!.level).toBe("on");
    expect(parsed!.configured).toBe("off");
    expect(parsed!.tier).toBe("unavailable");
    expect(parsed!.overrideTier).toBe("environment");
    expect(parsed!.items.map(item => item.id)).toEqual(SIDECAR_ORDER);
    const google = parsed!.items.find(item => item.id === "google")!;
    expect(google.settings).toEqual({ port: 8767, connectedAccounts: 2 });
    expect(JSON.stringify(parsed)).not.toMatch(/YA29-SECRET|person@example\.org|\/home\/user|198\.51\.100/);
    expect(formatMemoryBytes(google.memoryBytes, "google", true)).toBe("64.0 MiB");
    expect(describeSettings(google)).toContain("2 connected accounts");
    expect(formatAuditSummary(parsed!.lastAudit)).toBe("Passed (web) · 2026-12-06 08:15:00Z");
  });

  it("loads distinct selected-node sidecars and air-gap states and switches air-gap on mockPrimary", async () => {
    const transport = mockPrimary({
      sidecars: {
        primary: {
          airgapped: false,
          lastAudit: { at: "2026-12-06T08:15:00Z", session: "web", verdict: "pass", problemCount: 0 },
        },
        member: {
          airgapped: true,
          overrideTier: "environment",
          lastAudit: null,
        },
      },
    });

    const primaryInitial = await loadSidecars(transport, "primary");
    expect(primaryInitial?.level).toBe("off");
    expect(primaryInitial?.lastAudit?.verdict).toBe("pass");
    expect(primaryInitial?.items.find(i => i.id === "searxng")?.settings.healthyEngines).toBe(4);

    const memberInitial = await loadSidecars(transport, "member");
    expect(memberInitial?.level).toBe("on");
    expect(memberInitial?.overrideTier).toBe("environment");
    expect(memberInitial?.lastAudit).toBeNull();

    // Switching primary air-gap ON persists and blocks every action that starts something online.
    const setOn = await transport.run({ node: "primary", action: "airgap.set", inputs: { level: "on" } });
    expect("stepUp" in setOn ? false : setOn.ok !== false).toBe(true);
    expect((await loadSidecars(transport, "primary"))?.level).toBe("on");
    const refusedSearx = await transport.run({ node: "primary", action: "searxng.start", inputs: {} });
    expect("stepUp" in refusedSearx ? true : refusedSearx.ok).toBe(false);
    for (const [action, inputs] of [["images.start", { noSiglip: true }], ["voice.start", {}]] as const) {
      const refused = await transport.run({ node: "primary", action, inputs });
      expect("stepUp" in refused ? "" : refused.refused, action).toBe("airgapped");
    }
    // Stopping a service and starting the local daemon stay possible.
    const localDaemon = await transport.run({ node: "primary", action: "codex.start", inputs: {} });
    expect("stepUp" in localDaemon ? false : localDaemon.ok !== false).toBe(true);

    // Member held by stricter environment tier refuses lowering to `off` and stays `on`.
    // Lowering to `off` is danger (owner Q76b): nothing runs before the step-up.
    const offRequest = { node: "member", action: "airgap.set", inputs: { level: "off" } };
    expect("stepUp" in await transport.run(offRequest)).toBe(true);
    const memberRefused = await transport.run(offRequest, await transport.stepUp(offRequest, "proof"));
    expect("stepUp" in memberRefused ? undefined : memberRefused.ok).toBe(false);
    expect("stepUp" in memberRefused ? "" : memberRefused.summary).toContain("DREAMFERENCE_RAGON_AIRGAPPED");
    expect((await loadSidecars(transport, "member"))?.level).toBe("on");
  });

  it("propagates structured airgap.set refusals and excludes developer build actions from SidecarsPage", async () => {
    const transport = mockPrimary();
    const html = render(
      h(SidecarsPage, {
        node: transport.nodes[0],
        session: admin,
        transport,
        openJob: () => {},
      }),
    );
    expect(html).toContain("Air-gap mode · Primary");
    expect(html).toContain("<h3>SearXNG search</h3>");
    expect(html).toContain("<h3>Google service</h3>");
    expect(html).toContain("<h3>Image search</h3>");
    expect(html).toContain("<h3>Voice transcription</h3>");
    expect(html).toContain("<h3>Ragon app-server daemon</h3>");
    expect(html).toContain("<h3>Code index (`ragon-code`)</h3>");
    expect(html).toContain("<h3>Local file index (`ragon-docs`)</h3>");
    expect(html).toContain("<h3>Desktop app</h3>");
    expect(html).not.toContain("codex.build");
    expect(html).not.toContain("codex.test");
    expect(html).not.toContain("desktop.build");

    const prod = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return {
          status: 200,
          body: { primary: "p1", nodes: [{ id: "p1", name: "Primary", state: "online" }] },
        };
      }
      if (message.type === "admin/catalogue") {
        return {
          status: 200,
          body: {
            actions: {
              "airgap.status": { risk: "read" },
              "airgap.set": { risk: "change" },
            },
          },
        };
      }
      return {
        status: 200,
        body: {
          ok: false,
          result: {
            ok: false,
            refused: "stricter_tier",
            summary: "Air-gap stays on: DREAMFERENCE_RAGON_AIRGAPPED holds this node air-gapped.",
          },
        },
      };
    }, true);
    const out = await prod.run({ node: "p1", action: "airgap.set", inputs: { level: "off" } });
    expect(out).toEqual({
      ok: false,
      refused: "stricter_tier",
      summary: "Air-gap stays on: DREAMFERENCE_RAGON_AIRGAPPED holds this node air-gapped.",
    });
  });
});

describe("F20 Sidecars service rows", () => {
  it("picks one relevant action per service state", () => {
    expect(sidecarPrimarySlot(["start", "stop", "restart"], true)).toBe("stop");
    expect(sidecarPrimarySlot(["start", "stop", "restart"], false)).toBe("start");
    expect(sidecarPrimarySlot(["start", "restart"], true)).toBe("restart");
    expect(sidecarPrimarySlot(["setup", "restart"], false)).toBe("setup");
    expect(sidecarPrimarySlot([], false)).toBeUndefined();
  });

  it("shows name, state, memory and one action up front; settings and restart fold under the row", () => {
    const transport = mockPrimary();
    const node = transport.nodes[0];
    const actionsById = new Map(transport.catalogue(node.id).map(action => [action.id, action]));
    expect(actionsById.has("google.start") && actionsById.has("google.stop")).toBe(true);
    const row = (running: boolean) => render(renderSidecarCard({
      id: "google", node, airgapped: false, noSiglip: false, setNoSiglip: () => {}, busyKey: null, greyedActions: {},
      actionsById, message: "", triggerAction: () => {},
      card: { id: "google", running, enabled: true, state: running ? "running" : "stopped", memoryBytes: 512 * 1024 * 1024, settings: { port: 8090 } } as never,
    }));
    const on = row(true);
    const [front, folded] = on.split('<details class="admin-sidecar-more">');
    expect(front).toContain("<dt>Running</dt>");
    expect(front).toContain("<dt>Memory</dt>");
    expect(front.match(/<button/g)?.length).toBe(1);
    expect(front).toContain('data-admin-control="sidecar-google-stop"');
    expect(folded).toContain("<summary>More actions and settings: ");
    expect(folded).toContain('data-admin-control="sidecar-google-restart"');
    expect(folded).toContain("<dt>Settings</dt>");
    const off = row(false).split('<details class="admin-sidecar-more">')[0];
    expect(off).toContain('data-admin-control="sidecar-google-start"');
    expect(off.match(/<button/g)?.length).toBe(1);
  });

  it("puts the air-gap note once, next to the up-front button air-gap disables", () => {
    const transport = mockPrimary();
    const node = transport.nodes[0];
    const actionsById = new Map(transport.catalogue(node.id).map(action => [action.id, action]));
    const row = (running: boolean, airgapped: boolean) => render(renderSidecarCard({
      id: "google", node, airgapped, noSiglip: false, setNoSiglip: () => {}, busyKey: null, greyedActions: {},
      actionsById, message: "", triggerAction: () => {},
      card: { id: "google", running, enabled: true, state: running ? "running" : "stopped", memoryBytes: 0, settings: {} } as never,
    })).split('<details class="admin-sidecar-more">');
    for (const running of [true, false]) {
      const [front, fold] = row(running, true);
      expect(front).toContain(`data-admin-control="sidecar-google-${running ? "stop" : "start"}" disabled=""`);
      expect(front).toContain("This node is air-gapped.");
      expect(fold).not.toContain("This node is air-gapped.");
    }
    expect(row(true, false).join("")).not.toContain("This node is air-gapped.");
  });

  it("keeps the air-gap policy as its own section above the services", async () => {
    const transport = mockPrimary();
    const html = render(h(SidecarsPage, { node: transport.nodes[0], session: admin, transport, openJob: () => {} }));
    expect(html.indexOf('class="admin-airgap"')).toBeGreaterThanOrEqual(0);
    expect(html.indexOf('class="admin-airgap"')).toBeLessThan(html.indexOf("<h2>Services</h2>"));
    expect(html.indexOf("<h2>Services</h2>")).toBeLessThan(html.indexOf('class="admin-sidecar-card"'));
  });
});
