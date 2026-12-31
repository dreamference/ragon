import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { connectAdmin, webAdminMessage } from "../../production";
import { mockPrimary } from "../../transport";
import contract from "../contract.fixture.json";
import { ForgeAddress, ForgeCardView } from "./ForgePage";
import {
  loadForge,
  parseForgeStatus,
  parseForgeStorage,
  trustedForgeAdminUrl,
} from "./forge";

function stubContractWebFetch(overrides?: { statusFields?: unknown; storageFields?: unknown }) {
  const web = contract.web;
  const nodeId = contract.node.id;
  const reply = (status: number, body: unknown) =>
    new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
  const fetchSpy = vi.fn(async (input: string | URL | Request, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.pathname + input.search : input.url;
    if (url === "/api/admin/nodes") return reply(200, web["admin/nodes"]);
    if (url === "/api/admin/catalogue") return reply(200, web["admin/catalogue"]);
    if (url.startsWith(`/api/admin/v1/nodes/${nodeId}/operations`)) return reply(200, web["admin/v1/operations"]);
    if (url === "/api/admin/run") {
      const req = JSON.parse(String(init?.body ?? "{}")) as { node?: string; action?: string };
      expect(req.node).toBe(nodeId);
      if (req.action === "forge.status") {
        const base = web["run/forge.status"];
        const body = overrides && "statusFields" in overrides
          ? { ...base, result: { ...base.result, fields: overrides.statusFields } }
          : base;
        return reply(200, body);
      }
      if (req.action === "forge.storage") {
        const base = web["run/forge.storage"];
        const body = overrides && "storageFields" in overrides
          ? { ...base, result: { ...base.result, fields: overrides.storageFields } }
          : base;
        return reply(200, body);
      }
    }
    return reply(404, { error: "not_found" });
  });
  vi.stubGlobal("localStorage", { getItem: (key: string) => (key === "ragon.account.token" ? "contract-bearer" : null) });
  vi.stubGlobal("fetch", fetchSpy);
  return fetchSpy;
}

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

  it("shows a same-disk warning before the first backup", () => {
    const status = parseForgeStatus({
      enabled: true,
      role: "record",
      running: true,
      backup: { recorded: false, destinationWarning: "same_disk" },
    });
    const markup = render(h(ForgeCardView, { node: "node-a", status, storage: null }));
    expect(markup).toContain("The backup folder is on the same disk as the forge.");
    expect(markup).toContain("does not protect against a disk failure");
  });

  it("says that a backup without a destination does not protect against a disk failure", () => {
    const status = parseForgeStatus({
      enabled: true,
      role: "record",
      running: true,
      backup: { recorded: false, destinationWarning: "missing" },
    });
    const markup = render(h(ForgeCardView, { node: "node-a", status, storage: null }));
    expect(markup).toContain("No backup destination is configured.");
    expect(markup).toContain("does not protect against a disk failure");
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
    expect(html).toContain("Backup did not reach its destination.");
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

describe("the real AdminRunner forge answers through ragon web (shared contract fixture)", () => {
  it("loadForge reads forge.status and forge.storage over connectAdmin(webAdminMessage) and renders ForgeCardView", async () => {
    const fetchSpy = stubContractWebFetch();
    try {
      const transport = await connectAdmin(webAdminMessage, true);
      expect(transport.primary).toBe(contract.node.id);
      expect(transport.catalogue(contract.node.id).map(item => item.id)).toEqual(
        expect.arrayContaining(["forge.status", "forge.storage", "forge.on", "forge.off"]),
      );

      const snap = await loadForge(transport, contract.node.id);
      expect(snap.greyedReason).toBeNull();
      expect(snap.status?.enabled).toBe(true);
      expect(snap.status?.role).toBe("record");
      expect(snap.status?.running).toBe(true);
      expect(snap.status?.repositoriesReadable).toBe(true);
      expect(snap.status?.repositories).toEqual([
        { name: "owner/alpha", private: false, archived: false, mirror: false },
        { name: "owner/old", private: true, archived: true, mirror: false },
      ]);
      expect(snap.status?.link).toEqual({
        url: "http://127.0.0.1:3100/forge/",
        refusal: null,
      });
      expect(snap.status?.backup).toEqual({
        recorded: true,
        ok: true,
        at: 1_764_890_000,
        set: "forge-20261205-063000",
        sentTo: ["node-b"],
        errorCode: null,
        latestHeld: null,
        destinationWarning: "missing",
        savedToFolder: false,
      });
      expect(snap.status?.githubMirror).toEqual({
        enabled: true,
        at: 1_764_900_000,
        ok: true,
        stopped: false,
        failedCount: 0,
        heldCount: 1,
      });

      expect(snap.storage?.usage).toEqual({
        repositories: 2048,
        logs_artefacts: 512,
        dumps: 256,
        other: 128,
        total: 2944,
      });
      expect(snap.storage?.freeGb).toBe(215.4);
      expect(snap.storage?.budgetGb).toBe(10);
      expect(snap.storage?.backup.set).toBe("forge-20261205-063000");

      const html = render(
        h(ForgeCardView, {
          node: contract.node.name,
          status: snap.status,
          storage: snap.storage,
        }),
      );
      expect(html).toContain("On · Running");
      expect(html).toContain("Forge of record");
      expect(html).toContain("owner/alpha (shared); owner/old (private, archived)");
      expect(html).toContain("Enabled · up to date");
      expect(html).toContain("1 branch(es) held for review");
      expect(html).toContain(`Open forge administration on ${contract.node.name}`);
      expect(html).toContain("<code>http://127.0.0.1:3100/forge/</code>");
      expect(html).toContain("2.9 KB (10 GB budget)");
      expect(html).toContain("215.4 GB free");
      expect(html).toContain("Succeeded · forge-20261205-063000");
      expect(html).toContain("Sent to node-b");
      expect(fetchSpy.mock.calls.filter(call => call[0] === "/api/admin/run")).toHaveLength(2);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("detects when forge.status or forge.storage fields are renamed on the Python side", async () => {
    const baseStatus = contract.web["run/forge.status"].result.fields;
    const baseStorage = contract.web["run/forge.storage"].result.fields;

    // 1. Renaming `enabled` -> `isEnabled` causes parseForgeStatus to fail closed (`null`).
    stubContractWebFetch({
      statusFields: { ...baseStatus, isEnabled: baseStatus.enabled, enabled: undefined },
    });
    try {
      const transport = await connectAdmin(webAdminMessage, true);
      expect((await loadForge(transport, contract.node.id)).status).toBeNull();
    } finally {
      vi.unstubAllGlobals();
    }

    // 2. Renaming `repositories` item `name` -> `full_name` drops all repositories;
    //    renaming `repositoriesReadable` -> `repos_readable` marks list unreadable;
    //    renaming `githubMirror` -> `mirror` drops GitHub mirror state;
    //    renaming `adminUrl` -> `url` drops the projected Forge admin hand-off link;
    //    renaming `backup.sentTo` -> `backup.sent_to` drops backup destinations.
    stubContractWebFetch({
      statusFields: {
        ...baseStatus,
        repos_readable: baseStatus.repositoriesReadable,
        repositoriesReadable: undefined,
        repositories: baseStatus.repositories.map(({ name, ...rest }) => ({ ...rest, full_name: name })),
        mirror: baseStatus.githubMirror,
        githubMirror: undefined,
        url: baseStatus.adminUrl,
        adminUrl: undefined,
        backup: { ...baseStatus.backup, sent_to: baseStatus.backup.sentTo, sentTo: undefined },
      },
    });
    try {
      const transport = await connectAdmin(webAdminMessage, true);
      const snap = await loadForge(transport, contract.node.id);
      expect(snap.status?.repositoriesReadable).toBe(false);
      expect(snap.status?.repositories).toEqual([]);
      expect(snap.status?.githubMirror).toBeNull();
      expect(snap.status?.link).toEqual({ url: null, refusal: "unavailable" });
      expect(snap.status?.backup.sentTo).toEqual([]);
    } finally {
      vi.unstubAllGlobals();
    }

    // 3. Renaming `usage.logs_artefacts` -> `usage.logsArtefacts` causes parseForgeStorage to fail closed (`null`).
    stubContractWebFetch({
      storageFields: {
        ...baseStorage,
        usage: {
          ...baseStorage.usage,
          logsArtefacts: baseStorage.usage.logs_artefacts,
          logs_artefacts: undefined,
        },
      },
    });
    try {
      const transport = await connectAdmin(webAdminMessage, true);
      expect((await loadForge(transport, contract.node.id)).storage).toBeNull();
    } finally {
      vi.unstubAllGlobals();
    }

    // 4. Renaming `freeGb` -> `free_gb` drops the free-space reading.
    stubContractWebFetch({
      storageFields: { ...baseStorage, free_gb: baseStorage.freeGb, freeGb: undefined },
    });
    try {
      const transport = await connectAdmin(webAdminMessage, true);
      expect((await loadForge(transport, contract.node.id)).storage?.freeGb).toBeNull();
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

describe("the repository line of a stopped Forge (#6569)", () => {
  const repositories = (status: Record<string, unknown>, bytes: number) => {
    const storage = parseForgeStorage({ budgetGb: 100, usage: { repositories: bytes, logs_artefacts: 0, dumps: 0, other: 0, total: bytes } });
    expect(storage?.usage.repositories).toBe(bytes);
    const card = line(render(h(ForgeCardView, { node: "node-a", status: parseForgeStatus(status), storage })));
    return card;
  };
  const line = (markup: string) => markup.split("<dt>Repositories</dt><dd>")[1]!.split("</dd>")[0];

  it.fails("stopped_forge_with_repository_bytes_does_not_claim_none (#6569)", () => {
    expect(repositories({ enabled: false, role: "record", running: false, repositoriesReadable: false }, 5_000_000_000))
      .toBe("Repository list unavailable");
    expect(repositories({ enabled: false, role: null, running: false, repositoriesReadable: false }, 5_000_000_000))
      .toBe("Repository list unavailable");
  });
  it("says None for a Forge that was never set up, and for an empty list that was read", () => {
    expect(repositories({ enabled: false, role: null, running: false, repositoriesReadable: false }, 0)).toBe("None");
    expect(repositories({ enabled: true, role: "record", running: true, repositoriesReadable: true, repositories: [] }, 0)).toBe("None");
  });
});
