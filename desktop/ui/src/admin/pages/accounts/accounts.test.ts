import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { AdminPage } from "../../AdminShell";
import { submit } from "../../ActionForm";
import { connectAdmin } from "../../production";
import type { Session } from "../../transport";
import { AccountsOnceDialog, AccountsPage, AccountsPeopleSection, runAccountsMutation } from "./AccountsPage";
import {
  formatEpochUtc,
  groupSetRequest,
  inviteRequest,
  loadAccounts,
  readFeedbackPage,
  parseAccountsSnapshot,
  removedUserRequest,
  resetRequest,
  savedLimits,
  stopKeyRequest,
  unsavedLimitEdits,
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
        return { status: 200, body: { ok: true, result: { ok: true, summary: "Done", once: { link: "https://node.local/invite#token=abc" } } } };
      }
      return { status: 200, body: { ok: true, result: { ok: true, summary: "Done", once: { link: "https://node.local/invite#token=inv", code: "ABCD-2345", qr: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"></svg>' } } } };
    }, true);

    // Even when Member is offline, Accounts renders its loading/mounted view on Member and Primary, and hides when accounts=false.
    const memberHtml = render(h(AdminPage, { area: "accounts", node: transport.nodes[0], session: adminSession, transport, openJob: () => {} }));
    expect(memberHtml).toContain("<h1>Accounts on Member</h1>");
    expect(memberHtml).toContain("Reading accounts from the primary node.");
    const offHtml = render(h(AdminPage, { area: "accounts", node: transport.nodes[1], session: { ...adminSession, accounts: false }, transport, openJob: () => {} }));
    expect(offHtml).toContain("Area unavailable");

    // With Member selected, account requests and picks are still addressed to the primary.
    const snap = await loadAccounts(transport, MEMBER);
    expect(snap?.keys).toEqual([{ selector: KEY_SEL, username: "ana", name: "laptop", lastUse: null }]);
    expect(calls.filter(c => c.type === "admin/pick" && c.node === PRIMARY).length).toBeGreaterThanOrEqual(8);

    // Overlay 428 step-up on `node.user.stop` and strips unexpected `once`.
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
    expect("once" in handRes ? handRes.once : undefined).toEqual({ link: "https://node.local/invite#token=abc" });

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
    expect(() => groupSetRequest(MEMBER, "Bad Group", undefined, { ticks: { ana: true } }, [{ username: "ana", userId: null }])).toThrow();
    expect(() => userLimitsRequest(MEMBER, "ana", ["ana"], { sessions: null, tokensPerDay: null }, "99", "")).toThrow();
    expect(() => removedUserRequest(MEMBER, "node.user.purge", "missing", [])).toThrow();
  });

  it("a save takes only the limits it sent out of the person's unsaved edits (bug #6916)", () => {
    const saved = savedLimits({ sessions: 3, tokensPerDay: 5000 }, { name: "bob", sessions: 4 });
    expect(saved).toEqual({ sessions: 4, tokensPerDay: 5000 });
    expect(savedLimits(saved, { name: "bob", tokensPerDay: null })).toEqual({ sessions: 4, tokensPerDay: null });
    expect(unsavedLimitEdits({ username: "bob", sessions: "4", tokensPerDay: "6000" }, "bob", saved)).toEqual({ username: "bob", tokensPerDay: "6000" });
    // Typed again while the save ran, emptied while it ran, or typed for somebody else.
    expect(unsavedLimitEdits({ username: "bob", sessions: "3" }, "bob", saved)).toEqual({ username: "bob", sessions: "3" });
    expect(unsavedLimitEdits({ username: "bob", sessions: "" }, "bob", saved)).toEqual({ username: "bob", sessions: "" });
    expect(unsavedLimitEdits({ username: "ana", sessions: "4" }, "bob", saved)).toEqual({ username: "ana", sessions: "4" });
  });

  it("F12 + F14: renders Invite with two-role explanation above People table, shared toolbar with paging, person detail view, and named sections preserving #639 removal controls", async () => {
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return {
          status: 200,
          body: {
            primary: PRIMARY,
            nodes: [
              { id: PRIMARY, name: "Primary", state: "online" },
              { id: MEMBER, name: "Member", state: "online" },
            ],
          },
        };
      }
      if (message.type === "admin/catalogue") {
        return { status: 200, body: { actions: fullCatalogue } };
      }
      return { status: 200, body: { ok: true, result: { ok: true, fields: {} } } };
    }, true);

    const richSnapshot = parseAccountsSnapshot(
      {
        users: [
          {
            username: "ana",
            role: "user",
            created: 1_700_000_000,
            lastUse: 1_700_003_600,
            group: "research",
            limits: { sessions: 3, tokensPerDay: 50000 },
            effectiveLimits: { sessions: 3, tokensPerDay: 50000 },
            devices: ["laptop-01"],
            sessions: [{ id: "s-1", client: "ragon-web", device: "laptop-01", lastUse: 1_700_003_600 }],
            channels: [{ id: "0123456789abcdef", kind: "signal" }],
          },
          {
            username: "root",
            role: "admin",
            created: 1_699_000_000,
            lastUse: null,
            group: null,
            limits: { sessions: null, tokensPerDay: null },
            effectiveLimits: { sessions: 8, tokensPerDay: 100000 },
            devices: [],
            sessions: [],
            channels: [],
          },
        ],
        removed: [{ selector: "kept-person", name: "kept-person", removed: 10, keptUntil: 1_702_592_000, hasChat: false }],
        keys: [{ selector: KEY_SEL, username: "ana", name: "workstation", lastUse: 1_700_003_600 }],
        keysUnavailable: false,
        fleetLimits: { sessions: 8, tokensPerDay: 100000 },
      },
      { invites: [{ id: "inv-1", role: "user", group: "research", note: null, issuedBy: "root", expires: 1_700_090_000 }] },
      { groups: [{ name: "research", members: ["ana"], sessions: 4, tokensPerDay: 50000 }], fleet: { sessions: 8, tokensPerDay: 100000 } },
    )!;

    const overviewHtml = render(
      h(AccountsPage, {
        node: transport.nodes[0],
        session: adminSession,
        transport,
        openJob: () => {},
        initialSnapshot: richSnapshot,
      }),
    );

    // Invite sits above the People table and explains the two permitted roles (Q28, Q60).
    const invitePos = overviewHtml.indexOf('data-admin-control="accounts.invite"');
    const peoplePos = overviewHtml.indexOf('data-admin-control="accounts.people"');
    const invitesSectionPos = overviewHtml.indexOf('data-admin-control="accounts.invitations"');
    const groupsSectionPos = overviewHtml.indexOf('data-admin-control="accounts.groups"');
    const removedSectionPos = overviewHtml.indexOf('data-admin-control="accounts-removed"');
    expect(invitePos).toBeGreaterThan(-1);
    expect(invitePos).toBeLessThan(peoplePos);
    expect(peoplePos).toBeLessThan(invitesSectionPos);
    expect(invitesSectionPos).toBeLessThan(groupsSectionPos);
    expect(groupsSectionPos).toBeLessThan(removedSectionPos);

    expect(overviewHtml).toContain('aria-describedby="accounts-invite-role-help"');
    expect(overviewHtml).toContain(
      "Permitted roles: user (uses Ask and Work within fleet or group limits; no Admin access) and admin (full fleet administration). Groups set limits and node placement, never permissions.",
    );

    // People table adopts shared TableToolbar + sortable columns without inline promote/delete buttons on rows.
    expect(overviewHtml).toContain('class="admin-people-table"');
    expect(overviewHtml).toContain('data-admin-control="accounts-people.filter"');
    for (const col of ["name", "role", "group", "lastUse"]) {
      expect(overviewHtml).toContain(`data-admin-control="accounts-people.sort.${col}"`);
    }
    expect(overviewHtml).toContain("Showing 2 of 2 people");
    expect(overviewHtml).not.toContain('data-admin-control="accounts.person-detail"');
    expect(overviewHtml).not.toContain('data-admin-control="accounts-delete-user"');

    // #639 separate Restore and Delete permanently sections remain intact on Removed accounts.
    expect(overviewHtml).toContain('data-admin-control="accounts-restore"');
    expect(overviewHtml).toContain('data-admin-control="accounts-purge"');
    expect(overviewHtml).toContain("Delete kept-person permanently");

    // Selecting a person opens person details with limits, devices/sessions, keys, reset, role explanation and #639 delete button.
    const detailHtml = render(
      h(AccountsPage, {
        node: transport.nodes[0],
        session: adminSession,
        transport,
        openJob: () => {},
        initialSnapshot: richSnapshot,
        initialSelectedUser: "ana",
      }),
    );
    expect(detailHtml).toContain("Account details: ana");
    expect(detailHtml).toContain('data-admin-control="accounts.person-limits"');
    expect(detailHtml).toContain('value="3"');
    expect(detailHtml).toContain('data-admin-control="accounts.person-devices"');
    expect(detailHtml).toContain("Signed-in devices: laptop-01");
    expect(detailHtml).toContain('data-admin-control="accounts.person-keys"');
    expect(detailHtml).toContain('aria-label="Revoke key workstation (ana)"');
    expect(detailHtml).toContain('data-admin-control="accounts.person-reset"');
    expect(detailHtml).toContain('data-admin-control="accounts-delete-user"');
    expect(detailHtml).toContain('aria-label="Delete user ana"');

    // Long people lists page at 25 rows with no bulk selection checkboxes (F14).
    const thirtyUsers = Array.from({ length: 30 }, (_, idx) => ({
      username: `person-${String(idx).padStart(2, "0")}`,
      role: (idx % 5 === 0 ? "admin" : "user") as "user" | "admin",
      created: 1_700_000_000 + idx,
      lastUse: idx % 2 === 0 ? 1_700_003_600 + idx * 60 : null,
      group: idx % 3 === 0 ? "research" : null,
      limits: { sessions: null, tokensPerDay: null },
      effectiveLimits: { sessions: 8, tokensPerDay: 100000 },
      devices: [],
      sessions: [],
      channels: [],
      lockedFor: null,
      userId: null,
      hasPassword: null,
    }));
    const pagedPeopleHtml = render(
      h(AccountsPeopleSection, {
        users: thirtyUsers,
        groupNames: ["research"],
        selectedUser: null,
        onSelectPerson: () => {},
      }),
    );
    expect(pagedPeopleHtml).toContain("Showing 1–25 of 30 people");
    expect(pagedPeopleHtml).toContain("Page 1 of 2");
    expect(pagedPeopleHtml).not.toContain('type="checkbox"');

    // Duplicate key names on one person render unique data-admin-control ids without leaking selectors.
    const secondSel = `${"c".repeat(32)}:${"d".repeat(32)}`;
    const dupKeySnapshot = {
      ...richSnapshot,
      keys: [
        { selector: KEY_SEL, username: "ana", name: "workstation", lastUse: 1_700_003_600 },
        { selector: secondSel, username: "ana", name: "workstation", lastUse: null },
      ],
    };
    const dupKeysHtml = render(
      h(AccountsPage, {
        node: transport.nodes[0],
        session: adminSession,
        transport,
        openJob: () => {},
        initialSnapshot: dupKeySnapshot,
        initialSelectedUser: "ana",
      }),
    );
    expect(dupKeysHtml).toContain('data-admin-control="accounts.person-revoke-key.0"');
    expect(dupKeysHtml).toContain('data-admin-control="accounts.person-revoke-key.1"');
    expect(dupKeysHtml).not.toContain(KEY_SEL);
    expect(dupKeysHtml).not.toContain(secondSel);
  });

  it("preserves one-time invite and hand-over values when post-action refresh throws or fails, and clears removed user selection", async () => {
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return { status: 200, body: { primary: PRIMARY, nodes: [{ id: PRIMARY, name: "Primary", state: "online" }] } };
      }
      if (message.type === "admin/catalogue") {
        return { status: 200, body: { actions: fullCatalogue } };
      }
      return { status: 200, body: { ok: true, result: { ok: true, fields: {} } } };
    }, true);

    const inviteAction = transport.catalogue(PRIMARY).find(entry => entry.id === "node.user.invite")!;
    const removeAction = transport.catalogue(PRIMARY).find(entry => entry.id === "node.user.remove")!;

    // 1. Refresh throws after minting a one-time invite: once payload, summary and job are preserved!
    const events: string[] = [];
    let capturedOnce: { values: Record<string, string>; handOverUser?: string } | undefined;
    let capturedSummary = "";
    let refreshFailedCount = 0;

    await runAccountsMutation(
      transport,
      PRIMARY,
      {
        action: inviteAction,
        request: inviteRequest(PRIMARY, "admin", "24h", []),
      },
      "proof-token",
      {
        wasRequired: false,
        selectedUser: "ana",
        submitAction: async () => ({
          summary: "Invite created (admin).",
          once: {
            link: "https://primary.local/invite#token=once-keep-on-refresh-error",
            code: "KEEP-9999",
          },
          job: "job-invite-1",
        }),
        reloadAccounts: async () => {
          events.push("reload");
          throw new Error("primary read failed");
        },
        onStepUp() { events.push("stepUp"); },
        onStepUpRefused() { events.push("stepUpRefused"); },
        onCommitted(result) {
          events.push("committed");
          capturedSummary = result.summary;
          capturedOnce = result.once;
        },
        onRefreshed() { events.push("refreshed"); },
        onRefreshFailed() {
          events.push("refreshFailed");
          refreshFailedCount += 1;
        },
        onActionFailed() { events.push("actionFailed"); },
      },
    );

    expect(events).toEqual(["committed", "reload", "refreshFailed"]);
    expect(capturedSummary).toBe("Invite created (admin).");
    expect(refreshFailedCount).toBe(1);
    expect(capturedOnce).toEqual({
      values: {
        link: "https://primary.local/invite#token=once-keep-on-refresh-error",
        code: "KEEP-9999",
      },
      handOverUser: undefined,
    });
    const onceDialogHtml = render(
      h(AccountsOnceDialog, {
        values: capturedOnce!.values,
        handOverUser: capturedOnce!.handOverUser,
        close: () => {},
      }),
    );
    expect(onceDialogHtml).toContain("https://primary.local/invite#token=once-keep-on-refresh-error");
    expect(onceDialogHtml).toContain("KEEP-9999");

    // 2. Refresh resolves to undefined on hand-over reset: once link is still preserved and actionFailed is never called.
    let resetOnce: { values: Record<string, string>; handOverUser?: string } | undefined;
    await runAccountsMutation(
      transport,
      PRIMARY,
      {
        action: inviteAction,
        request: { node: PRIMARY, action: "node.user.reset", inputs: { name: "solo", handOver: true } },
        handOverUser: "solo",
      },
      "proof-token",
      {
        wasRequired: false,
        selectedUser: "solo",
        submitAction: async () => ({
          summary: "Reset link created.",
          once: { link: "https://primary.local/invite#token=once-handover" },
        }),
        reloadAccounts: async () => undefined,
        onStepUp() {},
        onStepUpRefused() {},
        onCommitted(result) { resetOnce = result.once; },
        onRefreshed() {},
        onRefreshFailed() { refreshFailedCount += 1; },
        onActionFailed() { throw new Error("must not mark action failed after commit"); },
      },
    );
    expect(refreshFailedCount).toBe(2);
    expect(resetOnce).toEqual({
      values: { link: "https://primary.local/invite#token=once-handover" },
      handOverUser: "solo",
    });

    // 3. Removing the selected user clears selectedUser immediately.
    let cleared = false;
    let refreshedActiveSelection: string | null = "ana";
    await runAccountsMutation(
      transport,
      PRIMARY,
      {
        action: removeAction,
        request: { node: PRIMARY, action: "node.user.remove", inputs: { name: "ana" } },
      },
      "proof-token",
      {
        wasRequired: true,
        selectedUser: "ana",
        submitAction: async () => ({ summary: "Removed ana." }),
        reloadAccounts: async () => ({
          users: [],
          removed: [],
          keys: [],
          keysUnavailable: false,
          fleetLimits: { sessions: null, tokensPerDay: null },
          invites: [],
          groups: [],
          setAside: [],
        }),
        onStepUp() {},
        onStepUpRefused() {},
        onCommitted(result) { cleared = result.clearSelectedUser; },
        onRefreshed(_snap, activeSelected) { refreshedActiveSelection = activeSelected; },
        onRefreshFailed() {},
        onActionFailed() {},
      },
    );
    expect(cleared).toBe(true);
    expect(refreshedActiveSelection).toBeNull();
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
