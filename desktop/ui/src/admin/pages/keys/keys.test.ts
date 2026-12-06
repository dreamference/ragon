import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { submit } from "../../ActionForm";
import { mockPrimary, needsStepUp, type Session } from "../../transport";
import { KeysPage } from "./KeysPage";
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
});
