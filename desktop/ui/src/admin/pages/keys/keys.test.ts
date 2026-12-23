import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { attemptNamedCopy, Once, selectElementContents, submit } from "../../ActionForm";
import { mockPrimary, needsStepUp, type Session } from "../../transport";
import { KeysInventoryTable, KeysPage } from "./KeysPage";
import {
  buildAdminKeyRevokeRequest,
  buildRegularKeyRevokeRequest,
  classifyCertificateExpiry,
  loadKeysInventory,
  parseKeysInventory,
} from "./keys";

const adminSession: Session = {
  reachable: true,
  accounts: true,
  local: false,
  signedIn: true,
  user: "ana",
  role: "admin",
  apiKey: false,
};

const NODE_A = "11111111-1111-4111-8111-111111111111";
const NODE_B = "22222222-2222-4222-8222-222222222222";
const UID_ANA = "0123456789abcdef0123456789abcdef";
const KREF_ANA = "fedcba9876543210fedcba9876543210";
const SELECTOR_ANA = `${UID_ANA}:${KREF_ANA}`;

describe("A53 Keys and certificates model and page", () => {
  it("parses verified certificates, preserves expired UTC timestamps, and strips planted secrets", () => {
    const rawKey = `sk-ragon-${"x".repeat(43)}`;
    const hash64 = "9".repeat(64);
    const snap = parseKeysInventory(
      {
        nodeId: NODE_A,
        certificatesUnavailable: false,
        privateKey: "-----BEGIN PRIVATE KEY-----",
        certificates: [
          {
            nodeId: NODE_A,
            service: "model_gate",
            state: "available",
            evidence: "configured_listener_file",
            expiresAt: "2025-01-01T00:00:00Z",
            fingerprint: "a".repeat(64),
            issuerFingerprint: "b".repeat(64),
            servesWebListener: true,
            pem: "-----BEGIN CERTIFICATE-----",
            path: "/home/user/.local/share/dreamference/tls/server.pem",
          },
          {
            nodeId: NODE_A,
            service: "overlay_ca",
            state: "not_configured",
            reason: "remote_access_not_configured",
          },
        ],
        regularKeys: [
          {
            selector: SELECTOR_ANA,
            accountId: UID_ANA,
            username: "ana",
            keyId: KREF_ANA,
            name: `laptop ${rawKey} ops@example.org`,
            created: 1_764_800_000,
            lastUse: 1_764_803_600,
            status: "active",
            keyHash: hash64,
            secret: rawKey,
          },
          {
            selector: null,
            accountId: UID_ANA,
            username: "ana",
            keyId: "revoked-1",
            name: "old-ci",
            created: 1_764_700_000,
            lastUse: null,
            revokedAt: 1_764_750_000,
            status: "revoked",
          },
        ],
        adminKeys: [
          {
            key: "ci-read",
            name: "ci-read",
            accountId: UID_ANA,
            username: "ana",
            actions: ["cert.list"],
            created: 1_764_800_000,
            expires: 1_765_400_000,
            lastUse: 1_764_804_000,
            revocable: true,
            keyHash: hash64,
          },
        ],
      },
      NODE_A,
    );

    expect(snap.certificatesUnavailable).toBe(false);
    expect(snap.nodeId).toBe(NODE_A);
    expect(snap.certificates).toHaveLength(2);
    expect(snap.certificates[0]).toMatchObject({
      service: "model_gate",
      state: "available",
      expiresAt: "2025-01-01T00:00:00Z",
      fingerprint: "a".repeat(64),
      issuerFingerprint: "b".repeat(64),
      renewable: false,
      revocable: false,
      servesWebListener: true,
    });
    expect(snap.regularKeys[0].name).toBe("laptop [redacted] ops[redacted]example.org");
    expect(snap.regularKeys[1].status).toBe("revoked");
    expect(snap.regularKeys[1].revocable).toBe(false);
    expect(snap.adminKeys[0].key).toBe("ci-read");

    const serialized = JSON.stringify(snap);
    expect(serialized).not.toContain(rawKey);
    expect(serialized).not.toContain(hash64);
    expect(serialized).not.toContain("-----BEGIN");
    expect(serialized).not.toContain("/home/user");
    expect(serialized).not.toContain("ops@example.org");
  });

  it("fails closed on mismatched or missing node UUID while preserving primary API keys", () => {
    const mismatch = parseKeysInventory(
      {
        nodeId: NODE_A,
        certificatesUnavailable: false,
        certificates: [
          {
            nodeId: NODE_A,
            service: "model_gate",
            state: "available",
            evidence: "configured_listener_file",
            expiresAt: "2027-01-01T00:00:00Z",
            fingerprint: "a".repeat(64),
            issuerFingerprint: "b".repeat(64),
          },
        ],
        regularKeys: [
          {
            selector: SELECTOR_ANA,
            accountId: UID_ANA,
            username: "ana",
            keyId: KREF_ANA,
            name: "primary-key",
            created: 1_764_800_000,
            lastUse: null,
            status: "active",
          },
        ],
      },
      NODE_B,
    );
    expect(mismatch.certificatesUnavailable).toBe(true);
    expect(mismatch.certificatesReason).toBe("node_identity_mismatch");
    expect(mismatch.certificates).toEqual([]);
    expect(mismatch.nodeId).toBeNull();
    expect(mismatch.regularKeys).toHaveLength(1);

    const rowMismatch = parseKeysInventory(
      {
        nodeId: NODE_B,
        certificatesUnavailable: false,
        certificates: [
          {
            nodeId: NODE_A,
            service: "model_gate",
            state: "available",
            evidence: "configured_listener_file",
            expiresAt: "2027-01-01T00:00:00Z",
            fingerprint: "a".repeat(64),
            issuerFingerprint: "b".repeat(64),
          },
        ],
      },
      NODE_B,
    );
    expect(rowMismatch.certificatesUnavailable).toBe(true);
    expect(rowMismatch.certificatesReason).toBe("node_identity_mismatch");
    expect(rowMismatch.certificates).toEqual([]);
  });

  it("classifies expired, expiring-soon (<=30d), and valid UTC certificate timestamps", () => {
    const now = Date.parse("2026-12-06T12:00:00Z");
    expect(classifyCertificateExpiry("2026-12-06T11:59:59Z", now)).toBe("expired");
    expect(classifyCertificateExpiry("2026-12-20T00:00:00+00:00", now)).toBe("expiring_soon");
    expect(classifyCertificateExpiry("2027-03-01T00:00:00Z", now)).toBe("ok");
  });

  it("validates revocation requests and revokes regular & admin keys through mockPrimary", async () => {
    const transport = mockPrimary({ overlay: true });
    const primarySnapshot = await loadKeysInventory(transport, transport.nodes[0], true);
    expect(primarySnapshot.certificatesUnavailable).toBe(false);
    expect(primarySnapshot.certificates.length).toBeGreaterThanOrEqual(2);
    expect(primarySnapshot.regularKeys.filter(k => k.status === "active")).toHaveLength(2);
    expect(primarySnapshot.adminKeys).toHaveLength(1);

    const targetRegular = primarySnapshot.regularKeys.find(k => k.status === "active")!;
    const reqRegular = buildRegularKeyRevokeRequest("member", targetRegular, primarySnapshot.regularKeys);
    expect(reqRegular).toEqual({
      node: "member",
      action: "node.user.stop",
      inputs: { name: targetRegular.username, key: targetRegular.selector! },
    });

    // Over overlay, `node.user.stop` (`risky`) requires step-up before revoking.
    const stepNeeded = await submit(transport, reqRegular);
    expect(stepNeeded).toEqual({ stepUp: "required", risk: "risky" });
    const stepped = await submit(transport, reqRegular, "admin-proof");
    expect(needsStepUp(stepped)).toBe(false);

    const afterRegular = await loadKeysInventory(transport, transport.nodes[1], true);
    expect(
      afterRegular.regularKeys.find(k => k.keyId === targetRegular.keyId)?.status,
    ).toBe("revoked");
    expect(() =>
      buildRegularKeyRevokeRequest("member", afterRegular.regularKeys.find(k => k.keyId === targetRegular.keyId)!, afterRegular.regularKeys),
    ).toThrow();

    // Revoking scoped admin key (`change` risk).
    const targetAdmin = afterRegular.adminKeys[0];
    const reqAdmin = buildAdminKeyRevokeRequest("primary", targetAdmin, afterRegular.adminKeys);
    const adminDone = await submit(transport, reqAdmin);
    expect(needsStepUp(adminDone)).toBe(false);
    const afterAdmin = await loadKeysInventory(transport, transport.nodes[0], true);
    expect(afterAdmin.adminKeys).toEqual([]);
  });

  it("renders disabled certificate mutation controls and T39 help on initial mount", () => {
    const transport = mockPrimary();
    const html = render(
      h(KeysPage, {
        node: transport.nodes[0],
        session: adminSession,
        transport,
        openJob: () => {},
      }),
    );
    expect(html).toContain("TLS certificates · Primary");
    expect(html).toContain("API keys");
    expect(html).toContain("Certificate renewal and revocation are unavailable");
    expect(html).toContain("Renew certificate");
    expect(html).toContain("Revoke certificate");
    expect(html).toContain("docs/admin/keys.md#cert-list");
  });

  it("shows what each key used, in total and by day, and only on a node that counts", () => {
    const id = (letter: string) => letter.repeat(32);
    const row = (letter: string, usage?: unknown) => ({
      selector: `${UID_ANA}:${id(letter)}`, accountId: UID_ANA, username: "ana", keyId: id(letter),
      name: `key-${letter}`, created: 1_764_800_000, lastUse: null, status: "active", usage,
    });
    const day = (n: number) => ({ day: `2026-12-${10 + n}`, requests: 1, inputTokens: 1_000, outputTokens: 50, key: "secret" });
    const shown = (regularKeys: unknown[]) => render(h(KeysInventoryTable, {
      snapshot: parseKeysInventory({ nodeId: NODE_A, certificates: [], regularKeys }, NODE_A),
      evalNow: 1_766_000_000, busy: false, canRevokeRegular: true, canRevokeAdmin: true, primaryDisplayName: "Primary",
      onRevokeRegular: () => {}, onRevokeAdmin: () => {},
    }));
    const odd = [{ ...day(1), requests: -1 }, { ...day(1), day: "<b>" }, { ...day(1), inputTokens: 1.5 }, 3];
    const html = shown([row("a", [...odd, ...Array.from({ length: 9 }, (_, n) => day(n))]), row("b"), row("c", odd)]);
    expect(html).toContain("Use, last 30 days");
    expect(html.match(/requests 9 · input tokens 9,000 · output tokens 450/g)).toHaveLength(1);
    expect(html.match(/<li>2026-12-1\d · requests 1 · input tokens 1,000 · output tokens 50<\/li>/g)).toHaveLength(7);
    expect(html).toContain("2026-12-18");
    expect(html).not.toContain("2026-12-11");
    expect(html).not.toContain("secret");
    const off = shown([row("a"), row("c", odd)]);
    expect(off).not.toContain("Use, last 30 days");
    expect(off).not.toContain("input tokens");
  });

  it("F16 + F14: renders aligned key columns, shared table toolbar, row menu, paging, and keeps primary-scope note", async () => {
    const transport = mockPrimary();
    const loaded = await loadKeysInventory(transport, transport.nodes[1], true);
    const html = render(
      h(KeysPage, {
        node: transport.nodes[1],
        session: adminSession,
        transport,
        openJob: () => {},
        nowMs: Date.parse("2026-12-06T12:00:00Z"),
        initialSnapshot: loaded,
      }),
    );

    // Keeps authoritative primary scope note even when Member is selected.
    expect(html).toContain("API keys live in the authoritative primary accounts store (Primary) and apply across the fleet.");
    expect(html).toContain('class="admin-keys-table"');
    expect(html).toContain('data-admin-control="keys.filter"');
    for (const col of ["name", "owner", "scope", "lastUse", "status"]) {
      expect(html).toContain(`data-admin-control="keys.sort.${col}"`);
    }
    for (const heading of ["Name", "Owner", "Scope", "Last use", "Expiry / status", "Actions"]) {
      expect(html).toContain(heading);
    }
    expect(html).toContain('class="admin-row-menu"');
    expect(html).toContain("User API");
    expect(html).toContain("Admin API");
    expect(html).not.toContain('type="checkbox"');

    // Long key inventories page at 25 rows with scoped filtering and sorting (F14).
    const thirtyRegular = Array.from({ length: 30 }, (_, i) => ({
      selector: `${String(i).padStart(32, "0")}:${"f".repeat(32)}`,
      accountId: UID_ANA,
      username: i % 2 === 0 ? "ana" : "bo",
      keyId: `k-${i}`,
      name: `key-${String(i).padStart(2, "0")}`,
      created: 1_764_800_000 + i,
      lastUse: i % 3 === 0 ? null : 1_764_803_600 + i * 60,
      revokedAt: null,
      status: "active" as const,
      revocable: true,
    }));
    const pagedHtml = render(
      h(KeysInventoryTable, {
        snapshot: { ...loaded, regularKeys: thirtyRegular, adminKeys: [] },
        primaryDisplayName: "Primary",
        evalNow: Date.parse("2026-12-06T12:00:00Z"),
        canRevokeRegular: true,
        canRevokeAdmin: true,
        busy: false,
        onRevokeRegular: () => {},
        onRevokeAdmin: () => {},
      }),
    );
    expect(pagedHtml).toContain("Showing 1–25 of 30 API keys");
    expect(pagedHtml).toContain("Page 1 of 2");
  });

  it("F16: one-time key reveal dialog renders named Copy button, announces success, and selects value on failure", async () => {
    const idleHtml = render(h(Once, { values: { "API key": "sample-once-key" }, close: () => {} }));
    expect(idleHtml).toContain(">Copy API key</button>");
    expect(idleHtml).not.toContain('role="status"');
    expect(idleHtml).not.toContain('role="alert"');

    const copiedHtml = render(
      h(Once, {
        values: { "API key": "sample-once-key" },
        initialCopyStates: { "API key": "copied" },
        close: () => {},
      }),
    );
    expect(copiedHtml).toContain(">Copied API key</button>");
    expect(copiedHtml).toContain('<p role="status">API key copied to clipboard.</p>');

    const failedHtml = render(
      h(Once, {
        values: { "API key": "sample-once-key" },
        initialCopyStates: { "API key": "failed" },
        close: () => {},
      }),
    );
    expect(failedHtml).toContain('<p role="alert">Could not copy API key automatically. The value is selected below for manual copy.</p>');
    expect(failedHtml).toContain('data-admin-control="once.manual.API key"');
    expect(failedHtml).toContain('readOnly=""');
    expect(failedHtml).toContain('value="sample-once-key"');

    let focused = 0;
    let selected = 0;
    const target = {
      focus() { focused += 1; },
      select() { selected += 1; },
    };
    expect(await attemptNamedCopy("sample-once-key", async () => true, target)).toBe("copied");
    expect(selected).toBe(0);
    expect(await attemptNamedCopy("sample-once-key", async () => false, target)).toBe("failed");
    expect(focused).toBe(1);
    expect(selected).toBe(1);
    expect(await attemptNamedCopy("sample-once-key", async () => { throw new Error("clipboard denied"); }, target)).toBe("failed");
    expect(focused).toBe(2);
    expect(selected).toBe(2);
    expect(selectElementContents(target)).toBe(true);
  });
});
