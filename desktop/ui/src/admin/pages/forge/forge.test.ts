import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { connectAdmin } from "../../production";
import { mockPrimary, type AdminTransport } from "../../transport";
import contract from "../contract.fixture.json";
import { ForgeAddress, ForgeCardView } from "./ForgePage";
import {
  loadForge,
  parseForgeStatus,
  parseForgeStorage,
  trustedForgeAdminUrl,
} from "./forge";

describe("A52 Forge link and structured result validation", () => {
  it("accepts only clean loopback or LAN /forge/ URLs without credentials, query or hash", () => {
    expect(trustedForgeAdminUrl("http://127.0.0.1:3100/forge/", undefined)).toEqual({
      url: "http://127.0.0.1:3100/forge/",
      refusal: null,
    });
    expect(trustedForgeAdminUrl("https://gx10-1a2b.local:3100/forge/", undefined)).toEqual({
      url: "https://gx10-1a2b.local:3100/forge/",
      refusal: null,
    });
    expect(trustedForgeAdminUrl("http://127.0.0.1:3100/forge/", "unauthorized")).toEqual({
      url: null,
      refusal: "unauthorized",
    });
    for (const bad of [
      null,
      "",
      "ftp://gx10-1a2b.local:3100/forge/",
      "http://owner:secret@gx10-1a2b.local:3100/forge/",
      "http://gx10-1a2b.local:3100/forge/?token=secret",
      "http://gx10-1a2b.local:3100/forge/#secret",
      "http://gx10-1a2b.local:3100/other",
      "https://evil.example/forge/",
      "https://front.example.ts.net/forge/",
    ]) {
      expect(trustedForgeAdminUrl(bad, undefined), String(bad)).toEqual({
        url: null,
        refusal: "unavailable",
      });
    }
  });

  it("drops planted credentials and arbitrary strings from status, storage and rendered card markup", () => {
    const status = parseForgeStatus({
      enabled: true,
      role: "record",
      running: true,
      frozen: true,
      adminUrl: "http://owner:planted-pass@gx10-1a2b.local:3100/forge/",
      repositoriesReadable: true,
      repositories: [
        { name: "owner/ragon", private: false, archived: false, mirror: false, token: "planted-repo-tok" },
        { name: "invalid repo?secret=1", private: true },
      ],
      backup: {
        recorded: true,
        ok: false,
        at: 1_764_890_000,
        set: "forge-20261205-063000",
        sentTo: ["node-b", "bad/planted-token"],
        errorCode: "incomplete_copies",
        error: "raw-backup-secret",
      },
      githubMirror: {
        enabled: true,
        account: "planted-gh-account",
        at: 1_764_900_000,
        ok: false,
        stopped: true,
        failedCount: 1,
        heldCount: 2,
      },
    });
    const storage = parseForgeStorage({
      usage: {
        repositories: 1_400_000_000,
        logs_artefacts: 200_000_000,
        dumps: 300_000_000,
        other: 100_000_000,
        total: 10_500_000_000,
      },
      freeGb: 180.5,
      budgetGb: 10,
      warnings: ["planted-warning-secret-value"],
      backup: status?.backup,
    });
    expect(status?.link).toEqual({ url: null, refusal: "unavailable" });
    expect(status?.repositories).toEqual([
      { name: "owner/ragon", private: false, archived: false, mirror: false },
    ]);
    expect(storage?.warnings).toEqual([
      "Repositories use 1.4 GB, above the 1 GB alarm.",
      "Forge uses 10.5 GB, above its 10 GB budget.",
    ]);
    const html = render(h(ForgeCardView, { node: "Primary", status, storage }));
    expect(html).not.toContain("Forge · Primary");
    expect(html).toContain("Forge admin pages are unavailable on this node.");
    expect(html).toContain("Backup did not reach two paired nodes.");
    for (const secret of [
      "planted-pass",
      "planted-repo-tok",
      "bad/planted-token",
      "raw-backup-secret",
      "planted-gh-account",
      "planted-warning-secret-value",
    ]) {
      expect(html).not.toContain(secret);
    }
  });

  it("projects distinct selected-node states in mockPrimary and preserves greyed platform refusals in connectAdmin", async () => {
    const mock = mockPrimary();
    const primarySnap = await loadForge(mock, "primary");
    const memberSnap = await loadForge(mock, "member");
    expect(primarySnap.status?.role).toBe("record");
    expect(primarySnap.status?.link.url).toBe("http://127.0.0.1:3100/forge/");
    expect(memberSnap.status?.role).toBe("mirror");
    expect(memberSnap.status?.link.url).toBe("http://member.local:3100/forge/");

    const overlayMock = mockPrimary({ overlay: true });
    expect((await loadForge(overlayMock, "primary")).status?.link).toEqual({
      url: null,
      refusal: "unauthorized",
    });

    const prod = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return {
          status: 200,
          body: {
            primary: "primary",
            nodes: [
              { id: "primary", name: "Primary", state: "online" },
              { id: "mac-member", name: "Studio", state: "online" },
            ],
          },
        };
      }
      if (message.type === "admin/catalogue") {
        return {
          status: 200,
          body: {
            actions: {
              "forge.status": { risk: "read" },
              "forge.storage": { risk: "read" },
              "forge.on": { risk: "change", long: true },
              "forge.off": { risk: "risky", long: true },
              "forge.password": { risk: "danger", noKey: true },
            },
          },
        };
      }
      if (message.type === "admin/run" && message.node === "mac-member") {
        return {
          status: 200,
          body: {
            ok: false,
            result: {
              ok: false,
              greyed: true,
              reason: "This action is only supported on Linux (this node runs macOS).",
            },
          },
        };
      }
      return {
        status: 200,
        body: {
          ok: true,
          risk: "change",
          result: { ok: true, summary: "Done", once: { password: "must-never-surface" } },
        },
      };
    }, true);

    // forge.password stays excluded from the Forge card's catalogue actions; once-output is suppressed on forge.on.
    expect(prod.catalogue("primary").map(item => item.id)).toEqual([
      "forge.status",
      "forge.storage",
      "forge.on",
      "forge.off",
    ]);
    const onReply = await prod.run({ node: "primary", action: "forge.on", inputs: {} });
    expect("once" in onReply ? onReply.once : undefined).toBeUndefined();

    const macSnap = await loadForge(prod, "mac-member");
    expect(macSnap).toEqual({
      status: null,
      storage: null,
      greyedReason: "This action is only supported on Linux (this node runs macOS).",
    });
  });
});

describe("F21 Forge hand-off", () => {
  it("labels the link as forge administration in a new tab and folds the address into copyable details", async () => {
    const url = "http://127.0.0.1:3100/forge/";
    const status = { role: "record", running: true, repositories: [], frozen: false, backup: null, githubMirror: null,
      link: trustedForgeAdminUrl(url, undefined) } as unknown as Parameters<typeof ForgeCardView>[0]["status"];
    const html = render(h(ForgeCardView, { node: "Primary", status, storage: null }));
    expect(html).toMatch(/<a [^>]*target="_blank"[^>]*>Open forge administration on Primary <span class="admin-help">\(opens in a new tab\)<\/span><\/a>/);
    expect(html).toContain('<details class="admin-forge-address"><summary>Forge address</summary><code>http://127.0.0.1:3100/forge/</code>');
    expect(html.split("<details")[0]).not.toContain(`<code>${url}</code>`);
    expect(render(h(ForgeAddress, { url, copy: async () => true }))).toContain('data-admin-control="forge-copy-address">Copy address</button>');
  });

  it("gives the address details a fresh copy state when the forge address changes", () => {
    const url = "http://127.0.0.1:3100/forge/";
    const status = { role: "record", running: true, repositories: [], frozen: false, backup: null, githubMirror: null,
      link: trustedForgeAdminUrl(url, undefined) } as unknown as Parameters<typeof ForgeCardView>[0]["status"];
    type Node = { type?: unknown; key?: string | null; props?: { children?: unknown } };
    const find = (node: unknown): Node | undefined => {
      if (Array.isArray(node)) return node.map(find).find(Boolean);
      if (!node || typeof node !== "object") return undefined;
      const element = node as Node;
      return element.type === ForgeAddress ? element : find(element.props?.children);
    };
    const address = find(ForgeCardView({ node: "Primary", status, storage: null }));
    expect(address?.key).toBe(url);
  });
});

describe("the real AdminRunner forge answers (shared contract fixture)", () => {
  it("loadForge turns forge.status and forge.storage from the runner into the page snapshot", async () => {
    const answers: Record<string, unknown> = contract;
    const transport = {
      catalogue: () => [{ id: "forge.status" }, { id: "forge.storage" }],
      run: async (request: { action: string }) => ({ ok: true, fields: answers[request.action] }),
    } as unknown as AdminTransport;
    const snap = await loadForge(transport, "primary");
    expect(snap.status?.role).toBe("record");
    expect(snap.status?.running).toBe(true);
    expect(snap.status?.repositories).toEqual([{ name: "owner/alpha", private: false, archived: false, mirror: false }]);
    expect(snap.status?.backup.set).toBe("forge-20261205-063000");
    expect(snap.status?.githubMirror?.enabled).toBe(true);
    expect(snap.storage?.usage.repositories).toBe(2048);
    expect(snap.storage?.usage.logs_artefacts).toBe(512);
    expect(snap.storage?.freeGb).toBe(215.4);
    expect(snap.storage?.backup.set).toBe("forge-20261205-063000");
  });
});
