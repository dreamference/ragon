// @vitest-environment happy-dom
// Every control the Ask reference emits resolves on a mounted page (spec §18.3, §18.5: "Resolve every emitted
// target in a mounted page"): each page of the preview fleet is mounted with its data loaded, and "take me
// there" is followed to exactly one labelled control for every registration, rows and per-node rows included.
import traceVector from "../../../../../ragon-rs/vectors/logging/trace-view.json";
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterAll, describe, expect, it } from "vitest";
import { AdminPage } from "../AdminShell";
import { areas, type Area } from "../english";
import { presentedActions } from "../production";
import { mockFleet } from "../pages/dashboard/mockFleet";
import { mockPrimary, previewActions, type Action, type AdminTransport, type NodeInfo, type Result, type Session } from "../transport";
import { anchorLabel, askToDraw, findAnchor, HIGHLIGHT_CLASS, takeMeThere, type AskDestination } from "./anchors";
import { locateControl } from "./AskBox";
import { pageRegistrations, type Registration } from "./registrations";
import { mountedSources } from "./mountedSources";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };
const KEY = `${"a".repeat(32)}:${"b".repeat(32)}`;
const BACKUP = "ragon-backup-20261201T023000Z.bak";

/** The way back of an update: the primary keeps a previous version, a member cannot tell which it keeps. */
const updateRollback: Action = {
  id: "update.rollback", area: "updates", label: "Roll back an update", risk: "risky", inputs: {}, effect: () => "", command: () => "",
};
const rollbackOffer = (primary: boolean) => primary
  ? { state: "stable", enabled: true, button: true, command: "", installed: { id: "b", version: "0.9.13" }, previous: { id: "a", version: "0.9.12" } }
  : { state: "unknown", button: false, command: "" };

/** The preview fleet with every presented action in its catalogue and the reads the custom pages load. */
function loadedFleet(): AdminTransport {
  const developer = mockPrimary({
    developer: Object.fromEntries(mockPrimary().nodes.map(node => [node.id, { hasSource: true, codex: true, desktop: true }])),
  });
  const accounts: Record<string, unknown> = {
    "node.user.list": {
      users: [
        { username: "sample-account", role: "admin", created: 1, devices: [], sessions: [], channels: [] },
        { username: "ana", role: "user", created: 1, group: "eng", devices: ["laptop"], sessions: [], channels: [{ id: "0123456789abcdef", kind: "signal" }] },
      ],
      removed: [{ selector: "gone", name: "gone", removed: 10, keptUntil: 1_702_592_000, hasChat: false }],
      keys: [{ selector: KEY, username: "ana", name: "laptop", lastUse: null }],
      keysUnavailable: false,
    },
    "node.user.invites": { invites: [{ id: "inv-1", role: "user", group: "eng", issuedBy: "sample-account", expires: 1_700_090_000 }] },
    "settings.get": { fields: [], raw: "" },
    // One node open and one drained, so both drain controls of the Nodes page are on it.
    "placement.show": { recent: [], nodes: [
      { node: "one", accepts: true, reservedFor: null, drained: false }, { node: "two", accepts: true, reservedFor: null, drained: true },
    ] },
    // The same two nodes in the Nodes table, and one that an older release paired.
    "fleet.nodes": { userCap: null, userCapDefault: 4, nodes: [["one", false, "ready"], ["two", true, "draining"], ["three", false, "old-way"]].map(([id, drained, state]) => ({
      id, name: id, primary: false, state, reason: "", detail: "", drained, version: "0.9.12",
      sessions: 0, seats: 12, cap: null, lastError: null, secretsLeft: false, addCommand: null,
    })) },
    "node.group.list": { groups: [{ name: "eng", members: ["ana"], sessions: 4, tokensPerDay: 50000 }], fleet: { sessions: 8, tokensPerDay: 100000 } },
    // Required with a ready preview, one link waiting for review and one deny record: every control of the section renders.
    "node.sso.show": { mode: "required", revision: 2, active: { revision: 1, label: "Example", issuer: "https://idp.example.com/realms/a", clientId: "client" }, staged: false, lastTest: { ok: true, at: 1_700_000_000 } },
    "node.sso.preview": { mode: "required", revision: 2, conditions: { testedRevision: true }, blockers: [], localOnlyLive: [], emptyPassword: [], belowPolicy: [], noPassword: [], companyOnly: [], uncheckedLinks: [], admins: [], members: [] },
    "node.sso.links": { links: [{ username: "ana", role: "user", issuer: "https://idp.example.com/realms/a", subject: "ab…yz", checked: 1_700_000_000, checkResult: "yes", review: true, suspended: false, unchecked: false }] },
    "node.sso.denied": { records: [{ username: "gone", since: 1_700_000_000 }] },
    "node.sso.recheck.status": { hours: 4, off: "", last_round: { closed: 1_700_000_000, links: 3, yes: 1, no: 2, unknown: 0, ended: 0, held: 2 }, open_round: { links: 0, done: 0 }, next_round: 1_700_014_400, held: 2, lines: [{ level: "red", text: "The provider refused 2 of 3 people." }] },
    "node.sso.password-policy": { active: true, empty: { count: 1, usernames: ["bob"] }, below_policy: { count: 0, usernames: [] }, below_policy_admins: { count: 0, usernames: [] }, unchecked: 2 },
    "node.signing-key.status": { current: { kid: "k1", since: 1_700_000_000 }, next: null, retiring: null, auto_days: 90, auto_off_reason: "", next_auto_at: null },
  };
  const backups: Record<string, Result> = {
    "backup.status": { ok: true, summary: "", fields: {
      destination: "this-node", fingerprint: "abcd1234abcd1234", timezone: "UTC", next: "", schedule: { every: "day", at: "02:30" },
      last: null, backups: [{ file: BACKUP, createdAt: "2026-12-01T02:30:00+00:00" }],
    } } as Result,
    "storage.usage": { ok: true, summary: "", fields: {
      kinds: { models: 1, caches: 1, logs: 1, indexes: 1, sessions: 1 }, freeBytes: 5e11, totalBytes: 1e12,
    } } as Result,
    "backup.destinations": { ok: true, summary: "", fields: { items: ["this-node", "nas"] } } as Result,
  };
  return {
    ...developer,
    catalogue: node => {
      const own = developer.catalogue(node);
      return [...own, ...[...presentedActions(), ...previewActions(), updateRollback].filter(action => !own.some(entry => entry.id === action.id))];
    },
    telemetry: () => true,
    traces: async () => ({ ...traceVector.overview, nodeCharts: null }),
    trace: async () => traceVector.trace,
    moveJob: async () => { throw new Error("no move job in this test"); },
    picks: (node, list) => list === "backup.list" ? [BACKUP] : developer.picks(node, list),
    read: (node, action, args) => action === "night.status" ? Promise.resolve({
      enabled: true, window: "22:00-06:00", queue: [], finished: [], reports: [], ...(node === developer.primary ? {} : { pausedUntil: "1h" }),
    }) : action in accounts ? Promise.resolve(accounts[action]) : developer.read(node, action, args),
    run: async (request, token) => {
      if (request.action in backups) return backups[request.action];
      const answer = await developer.run(request, token);
      return request.action === "host.check" && !("stepUp" in answer) && !answer.greyed
        ? { ...answer, fields: { ...answer.fields, rollback: rollbackOffer(request.node === developer.primary) } } : answer;
    },
  };
}

/** The dashboard's fleet: tags on every node and one problem of each kind that has a one-click fix. */
function problemFleet(): AdminTransport {
  const { transport } = mockFleet(4, { overrides: {
    0: { problems: [{ kind: "disk-full", freeGb: 3 }] },
    1: { problems: [{ kind: "memory-pressure" }] },
    2: { problems: [{ kind: "backup-failed" }] },
    3: { problems: [{ kind: "update-failed" }] },
  } });
  return {
    ...transport,
    catalogue: node => {
      const own = transport.catalogue(node);
      return [...own, ...[...presentedActions(), ...previewActions()].filter(action => !own.some(entry => entry.id === action.id))];
    },
  };
}

/** The row controls of the open person's details: one button each, no list to fall back to. */
const SELECTED_PERSON = new Set(["node.user.promote", "node.user.demote", "node.user.remove", "node.user.unlock"]);

/** A person's controls are on the page only after the administrator opens that person's details. */
async function openPerson(container: HTMLElement, name: string) {
  const button = container.querySelector<HTMLButtonElement>(`[data-admin-control="accounts-people.select.${name}"]`);
  if (!button || button.getAttribute("aria-pressed") === "true") return;
  await act(async () => { button.click(); });
  await settle();
}

/** What an administrator does on a page before a control appears: switch to the table. */
async function reveal(area: Area, container: HTMLElement) {
  if (area === "dashboard") {
    const table = Array.from(container.querySelectorAll("button")).find(button => button.textContent === "Table");
    if (table) await act(async () => { table.click(); });
  }
  await settle();
}

const settle = async () => {
  for (let round = 0; round < 6; round += 1) await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); });
};

const registrations: Registration[] = pageRegistrations(mountedSources(), [...presentedActions(), ...previewActions()]);
const mounts: Root[] = [];
afterAll(() => { for (const root of mounts) act(() => root.unmount()); });

describe("the Ask reference on mounted pages", () => {
  it("follows every registered control to one labelled element on a page of the loaded preview fleet", async () => {
    const fleets = [loadedFleet(), problemFleet()];
    const unresolved = new Set(registrations.map(item => `${item.page}/${item.id}`));
    const rowsFollowed = new Set<string>();
    for (const transport of fleets) for (const node of transport.nodes as NodeInfo[]) {
      for (const area of Object.keys(areas) as Area[]) {
        const container = document.createElement("div");
        document.body.append(container);
        const root = createRoot(container);
        mounts.push(root);
        await act(async () => {
          root.render(h(AdminPage, { area, node, session: admin, transport, openJob: () => {}, developerEnabled: true }));
        });
        await settle();
        await reveal(area, container);
        for (const person of area === "accounts" ? ["ana", "sample-account"] : [null]) {
          if (person !== null) await openPerson(container, person);
          for (const item of registrations.filter(entry => entry.page === area)) {
            const destination: AskDestination & { control: string } = { node: node.id, page: area, control: item.id };
            let element = findAnchor(container, destination) as HTMLElement | null;
            if (!element && SELECTED_PERSON.has(item.id)) {
              // One button for the person whose details are open: a destination reaches it only by naming them.
              const own = container.querySelector(`[data-ask-id="${item.id}"][data-ask-row]`)?.getAttribute("data-ask-row");
              if (own) element = findAnchor(container, { ...destination, row: own }) as HTMLElement | null;
            }
            if (!element) continue;
            expect(anchorLabel(element), `${area}/${item.id}`).not.toBe("");
            if (item.perRow) {
              const own = item.perNode ? `[data-ask-node="${node.id}"]` : "";
              const row = container.querySelector(`[data-ask-id="${item.id}"][data-ask-row]${own}`)!.getAttribute("data-ask-row")!;
              const reached = findAnchor(container, { ...destination, row }) as HTMLElement | null;
              expect(reached?.getAttribute("data-ask-row"), `${area}/${item.id} row ${row}`).toBe(row);
              rowsFollowed.add(`${area}/${item.id}`);
            }
            unresolved.delete(`${area}/${item.id}`);
          }
        }
        act(() => root.unmount());
        container.remove();
      }
    }
    expect(registrations.length).toBeGreaterThan(150);
    expect([...unresolved].sort(), "registered controls no mounted page renders").toEqual([]);
    expect(rowsFollowed.size).toBeGreaterThanOrEqual(8);
  }, 120_000);

  it("takes the administrator to a row's control and highlights it without submitting", async () => {
    const transport = loadedFleet();
    const container = document.createElement("div");
    document.body.append(container);
    const root = createRoot(container);
    mounts.push(root);
    const primary = transport.nodes.find(node => node.id === transport.primary) ?? transport.nodes[0];
    let submitted = 0;
    const counting: AdminTransport = { ...transport, run: (request, token) => { submitted += 1; return transport.run(request, token); } };
    await act(async () => {
      root.render(h(AdminPage, { area: "accounts", node: primary, session: admin, transport: counting, openJob: () => {} }));
    });
    await settle();
    const before = submitted;
    const announced: string[] = [];
    const navigator = { open: async () => {}, root: () => container, announce: (label: string) => { announced.push(label); } };
    const reached = await takeMeThere(navigator, { node: primary.id, page: "accounts", control: "node.group.remove", row: "eng" }, () => {});
    expect(reached).toBe(true);
    const button = container.querySelector('[data-ask-id="node.group.remove"][data-ask-row="eng"]')!;
    expect(button.classList.contains(HIGHLIGHT_CLASS)).toBe(true);
    expect(document.activeElement).toBe(button);
    expect(announced).toHaveLength(1);
    // A row the page does not show, and a control nobody registered, fail closed.
    expect(await takeMeThere(navigator, { node: primary.id, page: "accounts", control: "node.group.remove", row: "beta" }, () => {})).toBe(false);
    expect(await takeMeThere(navigator, { node: primary.id, page: "accounts", control: "master.override" }, () => {})).toBe(false);
    // Without a row the list holding every row's control is reached, never one row picked for the administrator.
    const list = findAnchor(container, { node: primary.id, page: "accounts", control: "node.user.purge" }) as HTMLElement | null;
    expect(list?.tagName).toBe("UL");
    expect(submitted).toBe(before);
    act(() => root.unmount());
  });

  it("reaches a person's limits with nobody open: the details open, the field is focused, nothing is submitted (rows 22, 23)", async () => {
    const transport = loadedFleet();
    const primary = transport.nodes.find(node => node.id === transport.primary) ?? transport.nodes[0];
    let submitted = 0;
    const counting: AdminTransport = { ...transport, run: (request, token) => { submitted += 1; return transport.run(request, token); } };
    const mount = async () => {
      const container = document.createElement("div");
      document.body.append(container);
      const root = createRoot(container);
      mounts.push(root);
      await act(async () => {
        root.render(h(AdminPage, { area: "accounts", node: primary, session: admin, transport: counting, openJob: () => {} }));
      });
      await settle();
      return { container, root };
    };
    const open = (container: HTMLElement) => container.querySelector("[data-admin-control='accounts.person-detail']")?.getAttribute("aria-label") ?? null;

    // takeMeThere: the named person's details open, the field is focused and highlighted.
    const page = await mount();
    const navigator = { open: settle, root: () => page.container, announce: () => {} };
    const before = submitted;
    expect(await takeMeThere(navigator, { node: primary.id, page: "accounts", control: "node.user.limits.sessions", row: "ana" }, () => {})).toBe(true);
    const field = page.container.querySelector<HTMLElement>('[data-ask-id="node.user.limits.sessions"]')!;
    expect(document.activeElement).toBe(field);
    expect(field.classList.contains(HIGHLIGHT_CLASS)).toBe(true);
    expect(open(page.container)).toContain("ana");
    // An open person stays open: the box never switches whose details are shown.
    expect(askToDraw("accounts", "node.user.limits.tokensPerDay", "sample-account")).toBe(false);
    await settle();
    expect(open(page.container)).toContain("ana");
    expect(submitted).toBe(before);
    act(() => page.root.unmount());
    page.container.remove();
    // The box's own path: ask the page to draw the control, then find it; nobody named: the administrator's own.
    const box = await mount();
    expect(open(box.container), "nobody open yet").toBeNull();
    const target = { area: "accounts", control: "node.user.limits.tokensPerDay", node: primary, place: "Accounts" } as unknown as Parameters<typeof locateControl>[1];
    expect(locateControl(box.container, target)).toBeNull();
    expect(askToDraw("accounts", "node.user.limits.tokensPerDay")).toBe(true);
    await settle();
    expect(locateControl(box.container, target)?.getAttribute("data-ask-id")).toBe("node.user.limits.tokensPerDay");
    expect(open(box.container), "the signed-in administrator's own details").toContain("sample-account");
    act(() => box.root.unmount());
    box.container.remove();

    expect(askToDraw("accounts", "node.user.limits.tokensPerDay"), "unmounted pages draw nothing").toBe(false);
  });

  it("draws a person's limits only once the people are loaded, so the box asks again after the page fills in", async () => {
    const transport = loadedFleet();
    const primary = transport.nodes.find(node => node.id === transport.primary) ?? transport.nodes[0];
    let release: () => void = () => {};
    const gate = new Promise<void>(resolve => { release = resolve; });
    const slow: AdminTransport = { ...transport, read: async (node, action, args) => {
      if (action === "node.user.list") await gate;
      return transport.read(node, action, args);
    } };
    const container = document.createElement("div");
    document.body.append(container);
    const root = createRoot(container);
    mounts.push(root);
    await act(async () => {
      root.render(h(AdminPage, { area: "accounts", node: primary, session: admin, transport: slow, openJob: () => {} }));
    });
    expect(askToDraw("accounts", "node.user.limits.tokensPerDay"), "nothing to open while the people load").toBe(false);
    release();
    await settle();
    expect(askToDraw("accounts", "node.user.limits.tokensPerDay")).toBe(true);
    await settle();
    expect(container.querySelector('[data-ask-id="node.user.limits.tokensPerDay"]')).not.toBeNull();
    act(() => root.unmount());
    container.remove();
  });
});
