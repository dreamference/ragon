import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { AdminPage } from "../../AdminShell";
import { submit } from "../../ActionForm";
import { connectAdmin } from "../../production";
import type { Session } from "../../transport";
import { AccountsOnceDialog } from "./AccountsPage";
import {
  formatEpochUtc,
  groupSetRequest,
  inviteRequest,
  loadAccounts,
  readFeedbackPage,
  parseAccountsSnapshot,
  removedUserRequest,
  resetRequest,
  stopKeyRequest,
  userLimitsRequest,
} from "./accounts";

const PRIMARY = "11111111-1111-4111-8111-111111111111";
const MEMBER = "22222222-2222-4222-8222-222222222222";
const KEY_SEL = `${"a".repeat(32)}:${"b".repeat(32)}`;

const adminSession: Session = {
  reachable: true,
  accounts: true,
  local: false,
  signedIn: true,
  user: "root",
  role: "admin",
  apiKey: false,
};

const fullCatalogue = {
  "node.user.list": { risk: "read" },
  "node.user.invites": { risk: "read" },
  "node.user.channels": { risk: "read" },
  "node.group.list": { risk: "read" },
  "node.user.invite": { risk: "change" },
  "node.user.invite-revoke": { risk: "change" },
  "node.user.reset": { risk: "danger" },
  "node.user.remove": { risk: "danger" },
  "node.user.restore": { risk: "risky" },
  "node.user.purge": { risk: "danger" },
  "node.user.stop": { risk: "risky" },
  "node.user.limits": { risk: "change" },
  "node.group.set": { risk: "change" },
  "node.group.remove": { risk: "risky" },
  "node.user.promote": { risk: "danger" },
  "node.user.demote": { risk: "danger" },
};

describe("A32 + A53 Accounts page and production bindings", () => {
  it("parses snapshot with secret redaction and distinguishes empty vs unavailable key store", () => {
    const leaked = `sk-ragon-${"x".repeat(43)}`;
    const hash = "f".repeat(64);
    const snap = parseAccountsSnapshot(
      {
        users: [
          {
            username: "ana",
            role: "user",
            service: false,
            created: 1_700_000_000,
            lastUse: 1_700_003_600,
            group: "eng",
            limits: { sessions: 2, tokensPerDay: null },
            effectiveLimits: { sessions: 2, tokensPerDay: 50000 },
            devices: ["laptop"],
            sessions: [{ id: "7", client: "ragon-web", device: "laptop", lastUse: 1_700_003_600 }],
            channels: [{ id: "0123456789abcdef", kind: "signal", chatIdentity: "+15550001111" }],
            passwordHash: "never-keep",
          },
          { username: "ragon-node-2", role: "user", service: true, created: 1 },
        ],
        removed: [{ selector: "gone", name: "gone", removed: 10, keptUntil: 1_702_592_000, hasChat: false }],
        keys: [{ selector: KEY_SEL, username: "ana", name: `key-${leaked}-${hash}`, lastUse: 1_700_003_600, rawKey: leaked }],
        keysUnavailable: false,
        fleetLimits: { sessions: 8, tokensPerDay: 100000 },
      },
      { invites: [{ id: "inv-1", role: "user", group: "eng", note: `n-${leaked}`, issuedBy: "root", expires: 1_700_090_000 }] },
      { groups: [{ name: "eng", members: ["ana"], sessions: 4, tokensPerDay: 50000 }], fleet: { sessions: 8, tokensPerDay: 100000 } },
    );
    expect(snap).toBeDefined();
    expect(snap!.users).toHaveLength(1);
    expect(JSON.stringify(snap)).not.toContain(leaked);
    expect(JSON.stringify(snap)).not.toContain(hash);
    expect(JSON.stringify(snap)).not.toContain("+15550001111");
    expect(JSON.stringify(snap)).not.toContain("never-keep");
    expect(snap!.keys[0].name).toBe("key-[redacted]-[redacted]");
    expect(formatEpochUtc(null)).toBe("Never");

    const emptyKeys = parseAccountsSnapshot({ users: [], removed: [], keys: [], keysUnavailable: false }, { invites: [] }, { groups: [] });
    expect(emptyKeys?.keysUnavailable).toBe(false);
    expect(emptyKeys?.keys).toEqual([]);

    const unavailKeys = parseAccountsSnapshot({ users: [], removed: [], keys: null, keysUnavailable: true }, { invites: [] }, { groups: [] });
    expect(unavailKeys?.keysUnavailable).toBe(true);

    // Malformed key selector fails closed.
    expect(parseAccountsSnapshot(
      { users: [], removed: [], keys: [{ selector: "bad-selector", username: "ana", name: "work", lastUse: null }] },
      { invites: [] },
      { groups: [] },
    )).toBeUndefined();
  });

  it("mounts AccountsPage on both Primary and Member when accounts are enabled and hides when off", async () => {
    const calls: Array<Record<string, unknown>> = [];
    const transport = await connectAdmin(async message => {
      calls.push(message);
      if (message.type === "admin/nodes") {
        return { status: 200, body: { primary: PRIMARY, nodes: [{ id: MEMBER, name: "Member", state: "offline" }, { id: PRIMARY, name: "Primary", state: "online" }] } };
      }
      if (message.type === "admin/catalogue") {
        return { status: 200, body: { actions: fullCatalogue } };
      }
      if (message.type === "admin/pick") {
        return { status: 200, body: { items: message.list === "node.user.keys" ? [KEY_SEL] : ["ana"] } };
      }
      if (message.type === "admin/stepUp") {
        return { status: 200, body: { token: `tok:${message.node}:${message.action}:${message.inputsHash}` } };
      }
      if (message.action === "node.user.list") {
        return { status: 200, body: { ok: true, result: { ok: true, fields: { users: [{ username: "ana", role: "user", created: 1, devices: [], sessions: [], channels: [] }], removed: [], keys: [{ selector: KEY_SEL, username: "ana", name: "laptop", lastUse: null }], keysUnavailable: false } } } };
      }
      if (message.action === "node.user.invites") {
        return { status: 200, body: { ok: true, result: { ok: true, fields: { invites: [] } } } };
      }
      if (message.action === "node.group.list") {
        return { status: 200, body: { ok: true, result: { ok: true, fields: { groups: [], fleet: { sessions: null, tokensPerDay: null } } } } };
      }
      // Try planting forbidden `once` on `node.user.stop` and bound-chat `node.user.reset`.
      if (message.action === "node.user.stop") {
        if (!message.stepUp) return { status: 428, body: { stepUp: "required", risk: "risky" } };
        return { status: 200, body: { ok: true, result: { ok: true, summary: "Revoked", once: { key: "planted-secret" } } } };
      }
      if (message.action === "node.user.reset") {
        return { status: 200, body: { ok: true, result: { ok: true, summary: "Done", once: { link: "https://node.local/invite?token=abc" } } } };
      }
      return { status: 200, body: { ok: true, result: { ok: true, summary: "Done", once: { link: "https://node.local/invite?token=inv", code: "ABCD-2345", qr: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"></svg>' } } } };
    }, true);

    // Even when Member is offline, Accounts renders its loading/mounted view on Member and Primary, and hides when accounts=false.
    const memberHtml = render(h(AdminPage, { area: "accounts", node: transport.nodes[0], session: adminSession, transport, openJob: () => {} }));
    expect(memberHtml).toContain("<h1>Accounts on Member</h1>");
    expect(memberHtml).toContain("Reading accounts from the primary node.");
    const offHtml = render(h(AdminPage, { area: "accounts", node: transport.nodes[1], session: { ...adminSession, accounts: false }, transport, openJob: () => {} }));
    expect(offHtml).toContain("This node offers no actions in this area.");

    // Load snapshot while Member is selected -> binds MEMBER in requests and fetches picks for MEMBER.
    const snap = await loadAccounts(transport, MEMBER);
    expect(snap?.keys).toEqual([{ selector: KEY_SEL, username: "ana", name: "laptop", lastUse: null }]);
    expect(calls.filter(c => c.type === "admin/pick" && c.node === MEMBER).length).toBeGreaterThanOrEqual(8);

    // Overlay 428 step-up on `node.user.stop` binds MEMBER and strips unexpected `once`.
    const stopReq = stopKeyRequest(MEMBER, snap!.keys[0], snap!.keys);
    expect(await submit(transport, stopReq)).toEqual({ stepUp: "required", risk: "risky" });
    const stopped = await submit(transport, stopReq, "admin-pass");
    expect(stopped).toEqual({ summary: "Revoked" });
    expect("once" in stopped && stopped.once).toBeFalsy();

    // Bound-chat reset strips `once`, whereas hand-over reset preserves `once.link`.
    const boundAcc = { ...snap!.users[0], channels: [{ id: "0123456789abcdef", kind: "signal" }] };
    const chatRes = await submit(transport, resetRequest(MEMBER, boundAcc, "0123456789abcdef", false), "admin-pass");
    expect("once" in chatRes && chatRes.once).toBeFalsy();
    const handRes = await submit(transport, resetRequest(MEMBER, snap!.users[0], undefined, true), "admin-pass");
    expect("once" in handRes ? handRes.once : undefined).toEqual({ link: "https://node.local/invite?token=abc" });

    // Invite once dialog renders QR as img data URI (never script injection), named Copy buttons, announced success and manual selection on failure (F16).
    const invRes = await submit(transport, inviteRequest(MEMBER, "user", "24h", []));
    const onceValues = "once" in invRes && invRes.once ? invRes.once : {};
    const dialogHtml = render(h(AccountsOnceDialog, { values: onceValues, handOverUser: "ana", close: () => {} }));
    expect(dialogHtml).toContain("Give this link to ana only; using it yourself is recorded");
    expect(dialogHtml).toContain('<img src="data:image/svg+xml;utf8,');
    expect(dialogHtml).toContain(">Copy Hand-over reset link</button>");
    expect(dialogHtml).toContain(">Copy Invite code</button>");

    const inviteCopiedHtml = render(h(AccountsOnceDialog, {
      values: onceValues,
      initialCopyStates: { "Invite link": "copied", "Invite code": "failed" },
      close: () => {},
    }));
    expect(inviteCopiedHtml).toContain('<p role="status">Invite link copied to clipboard.</p>');
    expect(inviteCopiedHtml).toContain('<p role="alert">Could not copy Invite code automatically. The value is selected below for manual copy.</p>');
    expect(inviteCopiedHtml).toContain('data-admin-control="once.manual.Invite code"');

    // Request validators reject unlisted values before transport.
    expect(() => stopKeyRequest(MEMBER, { selector: KEY_SEL, username: "root", name: "x", lastUse: null }, snap!.keys)).toThrow();
    expect(() => groupSetRequest(MEMBER, "Bad Group", ["ana"], ["ana"], "", "")).toThrow();
    expect(() => userLimitsRequest(MEMBER, "ana", ["ana"], "99", "")).toThrow();
    expect(() => removedUserRequest(MEMBER, "node.user.purge", "missing", [])).toThrow();
  });
});

it("discards feedback on refused and oversized replies", async () => {
  const signal = new AbortController().signal;
  const fetcher = vi.spyOn(globalThis, "fetch");
  try {
    fetcher.mockResolvedValueOnce(new Response("{}", { status: 403 }));
    await expect(readFeedbackPage("test", 0, signal)).rejects.toThrow();
    fetcher.mockResolvedValueOnce(Response.json({ entries: Array(9).fill({}), next: null }));
    await expect(readFeedbackPage("test", 0, signal)).rejects.toThrow();
    const tooLarge = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(new TextEncoder().encode('{"entries":[],"next":null}'));
        controller.enqueue(new Uint8Array(4 * 1024 * 1024).fill(32));
        controller.close();
      },
    });
    fetcher.mockResolvedValueOnce(new Response(tooLarge));
    await expect(readFeedbackPage("test", 0, signal)).rejects.toThrow("too large");
    const page = { entries: [{ id: "one", username: "user", text: "example" }], next: null };
    fetcher.mockResolvedValueOnce(Response.json(page));
    expect(await readFeedbackPage("test", 0, signal)).toEqual(page);
  } finally {
    fetcher.mockRestore();
  }
});
