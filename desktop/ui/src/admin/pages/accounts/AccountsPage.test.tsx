// @vitest-environment happy-dom
// The Admin Accounts page, rendered and pressed: each button goes through the real admin transport to a
// stand-in node that keeps the accounts, so what is asserted is the request the node received and the list
// the page shows after it re-reads (test-gap #3091 #3108 #3097 #3079 #3064 #3069).
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { connectAdmin } from "../../production";
import type { AdminTransport, NodeInfo, Session } from "../../transport";
import { sendOnV1 } from "../../v1Send";
import { confirmDialog, fakeNode, PRIMARY, settled, typeInto, type Outcome, type Risk } from "../fakeNode.testkit";
import { AccountsPage } from "./AccountsPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const RISKS: Record<string, Risk> = {
  "node.user.list": "read", "node.user.invites": "read", "node.group.list": "read", "node.user.keys": "read",
  "node.user.invite": "change", "node.user.invite-revoke": "change", "node.user.remove": "danger", "node.user.restore": "risky",
  "node.user.purge": "danger", "node.user.limits": "change", "node.group.set": "change", "node.group.remove": "risky",
  "node.user.promote": "danger", "node.user.demote": "danger",
};
const node: NodeInfo = { id: PRIMARY, name: "Primary", state: "online" };
const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false } as Session;

type Limits = { sessions: number | null; tokensPerDay: number | null };
interface Person { userId?: string; username: string; role: "user" | "admin"; limits: Limits }
interface State {
  people: Person[]; removed: Array<{ name: string; selector: string }>;
  invites: Array<{ id: string; role: "user" | "admin" }>; groups: Array<{ name: string; members: string[] } & Limits>;
  /** The node does not answer reads; it refuses changes; it answers a save of limits or a group only after this. */
  unread?: boolean; refuses?: boolean; held?: Promise<void>;
  setAside?: Array<{ name: string; userId: string | null; group: string | null } & Limits>;
  /** The next read of the accounts waits for this. */
  reading?: Promise<void>;
  /** The answer to a save of limits or a group is lost, after the node wrote it or before the save reached it; or the
   * node wrote it and its web server says, on v1 or on the old route, that its runner gave no answer. */
  lost?: "written" | "unwritten" | Unconfirmed;
}
type Unconfirmed = "unconfirmed on v1" | "unconfirmed on the old route";
const UNCONFIRMED: readonly Unconfirmed[] = ["unconfirmed on v1", "unconfirmed on the old route"];
/** What the web server answers then, byte for byte as ragon-rs/web/tests/admin_jobs.rs asserts it. */
const noAnswer = { code: "outcome_unconfirmed", message: "The node did not confirm the action's result." };
const person = (username: string, role: "user" | "admin" = "user"): Person => ({ username, role, limits: { sessions: null, tokensPerDay: null } });

function server(state: State) {
  const none: Limits = { sessions: null, tokensPerDay: null };
  return fakeNode({
    risks: RISKS,
    read(action) {
      if (state.unread) return undefined;
      if (action === "node.user.list") {
        // As the node answers: the group a person is in, and the limits that count (own, else the group's).
        return {
          users: state.people.map(p => {
            const group = state.groups.find(g => g.members.includes(p.username));
            const effectiveLimits = { sessions: p.limits.sessions ?? group?.sessions ?? null, tokensPerDay: p.limits.tokensPerDay ?? group?.tokensPerDay ?? null };
            return { username: p.username, userId: p.userId, role: p.role, created: 1_700_000_000, group: group?.name ?? null, limits: p.limits, effectiveLimits };
          }),
          removed: state.removed.map(r => ({ name: r.name, selector: r.selector, keptUntil: 1_900_000_000 })),
          keys: [], fleetLimits: none,
        };
      }
      if (action === "node.user.invites") return { invites: state.invites.map(i => ({ ...i, expires: 1_900_000_000 })) };
      if (action === "node.group.list") return { groups: state.groups, fleet: none, setAside: state.setAside };
      return undefined;
    },
    act(action, inputs): Outcome {
      if (state.refuses) return { summary: "refused", ok: false, reason: "refused" };
      const name = String(inputs.name ?? "");
      const who = () => state.people.find(p => p.username === name)!;
      if (action === "node.user.remove") {
        state.people = state.people.filter(p => p.username !== name);
        state.removed.push({ name, selector: name });
      } else if (action === "node.user.restore") {
        state.removed = state.removed.filter(r => r.selector !== name);
        state.people.push(person(name));
      } else if (action === "node.user.purge") state.removed = state.removed.filter(r => r.selector !== name);
      else if (action === "node.user.invite-revoke") state.invites = state.invites.filter(i => i.id !== inputs.invite);
      else if (action === "node.user.limits") {
        const { name: _, userId: _user, setAside, ...changes } = inputs;
        if (setAside) state.setAside = state.setAside?.filter(entry => entry.name !== name);
        who().limits = { ...who().limits, ...(changes as Partial<{ sessions: number | null; tokensPerDay: number | null }>) };
      }
      else if (action === "node.user.promote") who().role = "admin";
      else if (action === "node.user.demote") who().role = "user";
      else if (action === "node.group.set") {
        const group = String(inputs.group);
        const kept = state.groups.find(g => g.name === group) ?? { name: group, members: [], sessions: null, tokensPerDay: null };
        if (typeof inputs.expectedMembers === "string" && inputs.expectedMembers !== JSON.stringify([...kept.members].sort())) {
          return { summary: "Group membership changed. Reload and try again.", ok: false };
        }
        const { expectedMembers: _, memberIds: _ids, ...changes } = inputs;
        const next = { ...kept, ...(changes as Partial<typeof kept>), name: group };
        next.members = [...new Set(next.members)].sort();
        state.groups = [...state.groups.filter(g => g.name !== group), next];
      } else if (action === "node.group.remove") state.groups = state.groups.filter(g => g.name !== inputs.group);
      return { summary: `done ${action}` };
    },
  });
}

let host: HTMLDivElement;
let root: Root;
beforeEach(() => { host = document.body.appendChild(document.createElement("div")); root = createRoot(host); });
afterEach(() => { act(() => root.unmount()); host.remove(); });

async function open(state: State) {
  const node_ = server(state);
  const send: typeof node_.send = async message => {
    const fields = message as Record<string, unknown>;
    const { action } = fields;
    if (action === "node.user.list") await state.reading;
    if (action !== "node.user.limits" && action !== "node.group.set") return node_.send(message);
    await state.held;
    if (state.lost !== "unwritten") {
      const reply = await node_.send(message);
      if (state.lost === "unconfirmed on v1") return (await sendOnV1("admin/run", Object.fromEntries(Object.entries(fields).filter(([key]) => key !== "type")), async () => ({ status: 409, body: { error: noAnswer } })))!;
      if (state.lost === "unconfirmed on the old route") {
        return { status: 200, body: { ok: false, risk: "change", result: { ok: false, refused: noAnswer.code, summary: noAnswer.message } } };
      }
      return state.lost ? { status: 0, body: null, lost: true } : reply;
    }
    return { status: 0, body: null, lost: true };
  };
  const transport: AdminTransport = await connectAdmin(send, true);
  await act(async () => root.render(<AccountsPage node={node} session={session} transport={transport} openJob={() => undefined} />));
  await act(async () => undefined);
  return node_;
}
const control = (id: string) => host.querySelector<HTMLElement>(`[data-admin-control="${id}"]`);
const press = async (el: HTMLElement | null | undefined) => { expect(el).toBeTruthy(); await act(async () => el!.click()); };
const confirm = (n: { events: string[] }) => confirmDialog(n, node.name, "node.user.list");
// A button that acts at once, without a confirmation.
async function pressAndSettle(n: { events: string[] }, el: HTMLElement | null | undefined) {
  const before = n.events.length;
  await press(el);
  await settled(n, before, "node.user.list");
}

const fresh = (): State => ({
  people: [person("root", "admin"), person("ana"), person("bob")], removed: [], invites: [], groups: [],
});
const select = (name: string) => press(control(`accounts-people.select.${name}`));
const usernames = (state: State) => state.people.map(p => p.username);
/** The value the open person's card shows under a heading. */
const cardValue = (heading: string) => Array.from(control("accounts.person-detail")!.querySelectorAll("dt")).find(dt => dt.textContent === heading)?.nextElementSibling?.textContent;
/** A group's row in the groups table: name, members, limits. */
const groupRow = (name: string) => {
  const row = control(`accounts.remove-group.${name}`)?.closest("tr");
  return row ? Array.from(row.children).slice(0, 3).map(cell => cell.textContent) : null;
};
/** The group cell of a person's row in the people table. */
const groupOf = (name: string) => host.querySelector(`tr[data-person="${name}"]`)!.children[2].textContent;

describe("Admin Accounts page buttons", () => {
  it("removes an account with the page's button and lists it as removed", async () => {
    const state = fresh();
    const n = await open(state);
    const { received } = n;
    await select("ana");
    await press(control("accounts-delete-user"));
    await confirm(n);
    expect(received).toEqual([{ action: "node.user.remove", inputs: { name: "ana" }, stepUp: "proof-pw" }]);
    expect(usernames(state)).toEqual(["root", "bob"]);
    expect(control("accounts-removed")?.textContent).toContain("ana");
    expect(control("accounts-people.select.ana")).toBeNull();
  });

  it.each([
    ["no_link_address", /No link was made.*HTTPS.*web page for the network/],
    ["no_link_certificate", /No link was made.*HTTPS.*certificate/],
    ["no_link_name", /No link was made.*HTTPS.*no usable network name matching its certificate.*host name/],
    ["no_link_proxy", /No link was made.*proxy.*X-Forwarded-Proto/],
  ])("says why when the node has no HTTPS address for an invite link: %s", async (refused, why) => {
    const asked: unknown[] = [];
    const fake = server(fresh());
    // As ragon-rs/web/src/admin/mod.rs answers; the page words the reason in the admin's language.
    const send: typeof fake.send = async message => {
      const m = message as Record<string, unknown>;
      if (m.type !== "admin/run" || m.action !== "node.user.invite") return fake.send(message);
      asked.push(m.action);
      return { status: 409, body: { error: "No link was made.", refused } };
    };
    const transport: AdminTransport = await connectAdmin(send, true);
    await act(async () => root.render(<AccountsPage node={node} session={session} transport={transport} openJob={() => undefined} />));
    await act(async () => undefined);
    await press(control("accounts.create-invite"));
    for (let turn = 0; turn < 400 && !asked.length; turn++) await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    await act(async () => undefined);
    expect(Array.from(host.querySelectorAll("[role=alert]")).map(el => el.textContent).join(" ")).toMatch(why);
    expect(asked).toEqual(["node.user.invite"]);
  });

  it("restores a removed account with its button", async () => {
    const state = { ...fresh(), people: [person("root", "admin")], removed: [{ name: "ana", selector: "ana" }] };
    const n = await open(state);
    const { received } = n;
    await press(control("accounts-restore"));
    await confirm(n);
    expect(received).toEqual([{ action: "node.user.restore", inputs: { name: "ana" } }]);
    expect(usernames(state)).toEqual(["root", "ana"]);
    expect(control("accounts-people.select.ana")).toBeTruthy();
    expect(control("accounts-restore")).toBeNull();
  });

  it("purges a removed account for good with its button", async () => {
    const state = { ...fresh(), removed: [{ name: "cy", selector: "cy" }] };
    const n = await open(state);
    const { received } = n;
    await press(control("accounts-purge")!.querySelector("button"));
    await confirm(n);
    expect(received).toEqual([{ action: "node.user.purge", inputs: { name: "cy" }, stepUp: "proof-pw" }]);
    expect(state.removed).toEqual([]);
    expect(control("accounts-purge")).toBeNull();
    expect(control("accounts-removed")?.textContent).not.toContain("cy");
  });

  it("revokes an open invitation with its button", async () => {
    const state = { ...fresh(), invites: [{ id: "inv1", role: "user" as const }, { id: "inv2", role: "admin" as const }] };
    const n = await open(state);
    const { received } = n;
    await pressAndSettle(n, control("accounts.revoke-invite.inv1"));
    expect(received).toEqual([{ action: "node.user.invite-revoke", inputs: { invite: "inv1" } }]);
    expect(state.invites.map(i => i.id)).toEqual(["inv2"]);
    expect(control("accounts.revoke-invite.inv1")).toBeNull();
    expect(control("accounts.revoke-invite.inv2")).toBeTruthy();
  });

  it("sets a person's session and token limits with the details form", async () => {
    const state = fresh();
    const n = await open(state);
    const { received } = n;
    await select("bob");
    expect(cardValue("Effective limits")).toBe("No limit sessions · No limit tokens / UTC day");
    await typeInto(control("accounts.person-max-sessions") as HTMLInputElement, "3");
    await typeInto(control("accounts.person-max-tokens") as HTMLInputElement, "5000");
    await pressAndSettle(n, control("accounts.person-save-limits"));
    expect(received).toEqual([{ action: "node.user.limits", inputs: { name: "bob", sessions: 3, tokensPerDay: 5000 } }]);
    expect(state.people.find(p => p.username === "bob")!.limits).toEqual({ sessions: 3, tokensPerDay: 5000 });
    // The card shows what the page read again, and a card opened anew holds the saved limits.
    expect(cardValue("Effective limits")).toBe("3 sessions · 5000 tokens / UTC day");
    await select("ana");
    expect(cardValue("Effective limits")).toBe("No limit sessions · No limit tokens / UTC day");
    expect((control("accounts.person-max-sessions") as HTMLInputElement).value).toBe("");
    await select("bob");
    expect((control("accounts.person-max-sessions") as HTMLInputElement).value).toBe("3");
    expect((control("accounts.person-max-tokens") as HTMLInputElement).value).toBe("5000");
  });

  it("sends only the person's limits that were changed, and an emptied one as null (bug #6916)", async () => {
    const state = { ...fresh(), people: [person("root", "admin"), { ...person("bob"), limits: { sessions: 3, tokensPerDay: 5000 } }] };
    const n = await open(state);
    await select("bob");
    await typeInto(control("accounts.person-max-sessions") as HTMLInputElement, "4");
    await pressAndSettle(n, control("accounts.person-save-limits"));
    await typeInto(control("accounts.person-max-tokens") as HTMLInputElement, "");
    await press(control("accounts.person-save-limits"));
    await confirm(n);
    expect(n.received).toEqual([
      { action: "node.user.limits", inputs: { name: "bob", sessions: 4 } },
      { action: "node.user.limits", inputs: { name: "bob", tokensPerDay: null } },
    ]);
    expect(state.people.find(p => p.username === "bob")!.limits).toEqual({ sessions: 4, tokensPerDay: null });
  });

  const bobWithLimits = (): State => ({ ...fresh(), people: [person("root", "admin"), { ...person("bob"), limits: { sessions: 3, tokensPerDay: 5000 } }] });
  const limitInput = (which: "sessions" | "tokens") => control(`accounts.person-max-${which}`) as HTMLInputElement;
  const limitInputs = () => [limitInput("sessions").value, limitInput("tokens").value];
  const alerts = () => Array.from(host.querySelectorAll("[role=alert]")).map(el => el.textContent).join(" ");
  const bobLimits = (state: State) => state.people.find(p => p.username === "bob")!.limits;

  it("does not send a saved limit again when the list could not be read after the save (bug #6916)", async () => {
    const state = bobWithLimits();
    const n = await open(state);
    await select("bob");
    await typeInto(limitInput("sessions"), "4");
    state.unread = true;
    await pressAndSettle(n, control("accounts.person-save-limits"));
    expect(alerts()).toContain("refreshing the accounts list failed");
    expect(bobLimits(state)).toEqual({ sessions: 4, tokensPerDay: 5000 });

    // Another administrator changes the limit this form has saved; then only the other limit is edited here.
    bobLimits(state).sessions = 5;
    await typeInto(limitInput("tokens"), "6000");
    await pressAndSettle(n, control("accounts.person-save-limits"));
    expect(n.received[1]).toEqual({ action: "node.user.limits", inputs: { name: "bob", tokensPerDay: 6000 } });
    expect(bobLimits(state)).toEqual({ sessions: 5, tokensPerDay: 6000 });
    expect(limitInputs()).toEqual(["4", "6000"]);

    // What was saved counts as saved: the value the page read before is an edit again.
    await typeInto(limitInput("sessions"), "3");
    await pressAndSettle(n, control("accounts.person-save-limits"));
    expect(n.received[2]).toEqual({ action: "node.user.limits", inputs: { name: "bob", sessions: 3 } });
  });

  it("keeps an unsaved limit, and only that one, when another action reads the list again (bug #6916)", async () => {
    const state = { ...bobWithLimits(), invites: [{ id: "inv1", role: "user" as const }] };
    const n = await open(state);
    await select("bob");
    await typeInto(limitInput("tokens"), "6000");
    bobLimits(state).sessions = 5;
    await pressAndSettle(n, control("accounts.revoke-invite.inv1"));
    expect(limitInputs()).toEqual(["5", "6000"]);
    await pressAndSettle(n, control("accounts.person-save-limits"));
    expect(n.received[1]).toEqual({ action: "node.user.limits", inputs: { name: "bob", tokensPerDay: 6000 } });
    expect(bobLimits(state)).toEqual({ sessions: 5, tokensPerDay: 6000 });

    // Typed but not saved for one person, never shown for another.
    await typeInto(limitInput("tokens"), "7000");
    await select("root");
    expect(limitInputs()).toEqual(["", ""]);
    await select("bob");
    expect(limitInputs()).toEqual(["5", "6000"]);
  });

  // What is typed and then put back, what another administrator sets meanwhile, and the other limit's own edit.
  it.each([
    ["sessions", { sessions: 3, tokensPerDay: 5000 }, "4", { sessions: 5 }, ["5", "5000"], "6000", { tokensPerDay: 6000 }],
    ["tokens", { sessions: 3, tokensPerDay: 5000 }, "6000", { tokensPerDay: 7000 }, ["3", "7000"], "4", { sessions: 4 }],
    ["sessions", { sessions: null, tokensPerDay: null }, "4", { sessions: 5 }, ["5", ""], "6000", { tokensPerDay: 6000 }],
    ["tokens", { sessions: null, tokensPerDay: null }, "6000", { tokensPerDay: 7000 }, ["", "7000"], "4", { sessions: 4 }],
  ] as const)("forgets a %s limit put back to the saved one of %j (bug #6916)", async (which, saved, typed, theirs, shown, other, sent) => {
    const state = { ...bobWithLimits(), invites: [{ id: "inv1", role: "user" as const }] };
    Object.assign(bobLimits(state), saved);
    const n = await open(state);
    await select("bob");
    const before = limitInput(which).value;
    await typeInto(limitInput(which), typed);
    await typeInto(limitInput(which), before);
    Object.assign(bobLimits(state), theirs);
    await pressAndSettle(n, control("accounts.revoke-invite.inv1"));
    expect(limitInputs()).toEqual(shown);
    await typeInto(limitInput(which === "sessions" ? "tokens" : "sessions"), other);
    await pressAndSettle(n, control("accounts.person-save-limits"));
    expect(n.received[1]).toEqual({ action: "node.user.limits", inputs: { name: "bob", ...sent } });
    expect(bobLimits(state)).toEqual({ ...saved, ...theirs, ...sent });
  });

  it("keeps a limit typed back while its save is running, and sends it with the next save (bug #6916)", async () => {
    let answer = () => {};
    const state: State = { ...bobWithLimits(), held: new Promise(resolve => { answer = resolve; }) };
    const n = await open(state);
    await select("bob");
    await typeInto(limitInput("sessions"), "4");
    await press(control("accounts.person-save-limits"));
    await typeInto(limitInput("sessions"), "3");
    expect(n.received).toEqual([]);
    const before = n.events.length;
    answer();
    await settled(n, before, "node.user.list");
    expect(bobLimits(state)).toEqual({ sessions: 4, tokensPerDay: 5000 });
    expect(limitInputs()).toEqual(["3", "5000"]);
    await pressAndSettle(n, control("accounts.person-save-limits"));
    expect(n.received[1]).toEqual({ action: "node.user.limits", inputs: { name: "bob", sessions: 3 } });
  });

  it("forgets a limit typed back while its save was running and then refused (bug #6916)", async () => {
    let answer = () => {};
    const state: State = { ...bobWithLimits(), invites: [{ id: "inv1", role: "user" }], refuses: true, held: new Promise(resolve => { answer = resolve; }) };
    const n = await open(state);
    await select("bob");
    await typeInto(limitInput("sessions"), "4");
    await press(control("accounts.person-save-limits"));
    await typeInto(limitInput("sessions"), "3");
    answer();
    for (let turn = 0; turn < 400 && !alerts(); turn++) await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    expect(alerts()).not.toBe("");
    state.refuses = false;
    bobLimits(state).sessions = 5;
    await pressAndSettle(n, control("accounts.revoke-invite.inv1"));
    expect(limitInputs()).toEqual(["5", "5000"]);
  });

  it("keeps the typed limits when the save is refused, and sends them again (bug #6916)", async () => {
    const state = { ...bobWithLimits(), refuses: true };
    const n = await open(state);
    await select("bob");
    await typeInto(limitInput("sessions"), "4");
    await press(control("accounts.person-save-limits"));
    for (let turn = 0; turn < 400 && !alerts(); turn++) await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    expect(n.received).toHaveLength(1);
    expect(alerts()).not.toBe("");
    expect(limitInputs()).toEqual(["4", "5000"]);
    state.refuses = false;
    await pressAndSettle(n, control("accounts.person-save-limits"));
    expect(n.received[1]).toEqual({ action: "node.user.limits", inputs: { name: "bob", sessions: 4 } });
  });

  const alerted = async () => {
    for (let turn = 0; turn < 400 && !alerts(); turn++) await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    expect(alerts()).not.toBe("");
  };
  /** A save the node holds, with an invitation whose revocation reads the list again. */
  function holding(state: State): { state: State; answer(): void } {
    let answer = () => {};
    return { state: { ...state, invites: [{ id: "inv1", role: "user" }], held: new Promise(resolve => { answer = resolve; }) }, answer: () => answer() };
  }

  it("keeps a limit typed back while its save is running when the answer is lost (bug #6916)", async () => {
    const { state, answer } = holding({ ...bobWithLimits(), lost: "written" });
    const n = await open(state);
    await select("bob");
    await typeInto(limitInput("sessions"), "4");
    await press(control("accounts.person-save-limits"));
    await typeInto(limitInput("sessions"), "3");
    answer();
    await alerted();
    state.lost = undefined;
    expect(bobLimits(state)).toEqual({ sessions: 4, tokensPerDay: 5000 });
    await pressAndSettle(n, control("accounts.revoke-invite.inv1"));
    expect(limitInputs()).toEqual(["3", "5000"]);
    await pressAndSettle(n, control("accounts.person-save-limits"));
    expect(n.received[2]).toEqual({ action: "node.user.limits", inputs: { name: "bob", sessions: 3 } });
  });

  it.each(UNCONFIRMED)("keeps a limit typed back while its save is running when the save is %s (bug #6916)", async lost => {
    const { state, answer } = holding({ ...bobWithLimits(), lost });
    const n = await open(state);
    await select("bob");
    await typeInto(limitInput("sessions"), "4");
    await press(control("accounts.person-save-limits"));
    await typeInto(limitInput("sessions"), "3");
    answer();
    await alerted();
    state.lost = undefined;
    expect(bobLimits(state)).toEqual({ sessions: 4, tokensPerDay: 5000 });
    await pressAndSettle(n, control("accounts.revoke-invite.inv1"));
    expect(limitInputs()).toEqual(["3", "5000"]);
    await pressAndSettle(n, control("accounts.person-save-limits"));
    expect(n.received[2]).toEqual({ action: "node.user.limits", inputs: { name: "bob", sessions: 3 } });
  });

  it("sends a limit typed back after the answer to its save was lost, before the list is read (bug #6916)", async () => {
    const state: State = { ...bobWithLimits(), lost: "written" };
    const n = await open(state);
    await select("bob");
    await typeInto(limitInput("sessions"), "4");
    await press(control("accounts.person-save-limits"));
    await alerted();
    state.lost = undefined;
    await typeInto(limitInput("sessions"), "3");
    await pressAndSettle(n, control("accounts.person-save-limits"));
    expect(n.received[1]).toEqual({ action: "node.user.limits", inputs: { name: "bob", sessions: 3 } });
    expect(limitInputs()).toEqual(["3", "5000"]);
  });

  it("forgets a typed-back limit once the list shows that the lost save wrote nothing (bug #6916)", async () => {
    const { state, answer } = holding({ ...bobWithLimits(), lost: "unwritten" });
    state.invites.push({ id: "inv2", role: "user" });
    const n = await open(state);
    await select("bob");
    await typeInto(limitInput("sessions"), "4");
    await press(control("accounts.person-save-limits"));
    await typeInto(limitInput("sessions"), "3");
    answer();
    await alerted();
    await pressAndSettle(n, control("accounts.revoke-invite.inv1"));
    bobLimits(state).sessions = 5;
    await pressAndSettle(n, control("accounts.revoke-invite.inv2"));
    expect(limitInputs()).toEqual(["5", "5000"]);
  });

  it("promotes a person to administrator and demotes an administrator", async () => {
    const state = { ...fresh(), people: [person("root", "admin"), person("ana"), person("bob", "admin")] };
    const n = await open(state);
    const { received } = n;
    await select("ana");
    expect(control("accounts.person-demote")).toBeNull();
    await press(control("accounts.person-promote"));
    await confirm(n);
    expect(received[0]).toEqual({ action: "node.user.promote", inputs: { name: "ana" }, stepUp: "proof-pw" });
    expect(state.people.find(p => p.username === "ana")!.role).toBe("admin");
    expect(control("accounts.person-promote")).toBeNull();

    await press(control("accounts.person-demote"));
    await confirm(n);
    expect(received[1]).toEqual({ action: "node.user.demote", inputs: { name: "ana" }, stepUp: "proof-pw" });
    expect(state.people.find(p => p.username === "ana")!.role).toBe("user");
    expect(control("accounts.person-promote")).toBeTruthy();
    expect(control("accounts.person-demote")).toBeNull();
  });

  it("keeps what a group edit leaves alone and names what it clears before saving (bug #6377)", async () => {
    const state = { ...fresh(), groups: [{ name: "crew", members: ["root"], sessions: 1, tokensPerDay: 100 }] };
    const n = await open(state);
    const form = control("accounts.groups")!.querySelector("form")!;
    const [sessions, tokens] = Array.from(form.querySelectorAll<HTMLInputElement>("input[type=number]"));
    const box = (name: string) => Array.from(form.querySelectorAll<HTMLInputElement>("fieldset input[type=checkbox]"))
      .find(input => input.parentElement!.textContent!.trim() === name)!;

    // The saved group shows once its name is typed; only the edited field is sent.
    await typeInto(form.querySelector<HTMLInputElement>("input[required]")!, "crew");
    expect([sessions.value, tokens.value, box("root").checked, box("ana").checked]).toEqual(["1", "100", true, false]);
    await typeInto(sessions, "4");
    await pressAndSettle(n, form.querySelector<HTMLElement>("button"));
    expect(n.received).toEqual([{ action: "node.group.set", inputs: { group: "crew", sessions: 4 } }]);
    expect(groupRow("crew")).toEqual(["crew", "root", "4 sessions · 100 tokens / day"]);

    // Emptying a limit and unticking the last member are asked about, by name, and sent as explicit clears.
    await typeInto(tokens, "");
    await act(async () => box("root").click());
    await press(form.querySelector<HTMLElement>("button"));
    expect(n.received).toHaveLength(1);
    const asked = host.querySelector("dialog")!.textContent!;
    expect(asked).toContain("Removes every member from the group.");
    expect(asked).toContain("Clears the group's daily token limit.");
    expect(asked).not.toContain("Clears the group's session limit.");
    await confirm(n);
    expect(n.received[1]).toEqual({ action: "node.group.set", inputs: { group: "crew", members: [], expectedMembers: '["root"]', tokensPerDay: null } });
    expect(groupRow("crew")).toEqual(["crew", "No members", "4 sessions · No limit tokens / day"]);
  });

  for (const [field, initial, typed, theirs] of [
    ["sessions", 3, 4, 5],
    ["tokensPerDay", 5000, 6000, 7000],
    ["sessions", null, 4, 5],
  ] as const) {
    it(`forgets a group limit put back to the saved one (${field}, ${initial}) (bug #6998)`, async () => {
      const group = { name: "crew", members: ["root"], sessions: 3, tokensPerDay: 5000, [field]: initial };
      const state: State = { ...fresh(), groups: [group], invites: [{ id: "inv1", role: "user" }] };
      const n = await open(state);
      const form = control("accounts.groups")!.querySelector("form")!;
      const [sessions, tokens] = Array.from(form.querySelectorAll<HTMLInputElement>("input[type=number]"));
      const [limit, other, otherField] = field === "sessions"
        ? [sessions, tokens, "tokensPerDay"] as const
        : [tokens, sessions, "sessions"] as const;
      await typeInto(form.querySelector<HTMLInputElement>("input[required]")!, "crew");
      await typeInto(limit, String(typed));
      await typeInto(limit, String(initial ?? ""));
      state.groups = [{ ...group, [field]: theirs }];
      await pressAndSettle(n, control("accounts.revoke-invite.inv1"));
      const reread = limit.value;
      await typeInto(other, "8");
      const before = n.events.length;
      await press(form.querySelector("button"));
      if (host.querySelector("dialog")) await confirm(n);
      else await settled(n, before, "node.user.list");
      expect({ reread, request: n.received[1] }).toEqual({
        reread: String(theirs),
        request: { action: "node.group.set", inputs: { group: "crew", [otherField]: 8 } },
      });
    });
  }

  it("forgets a group member tick put back to the saved one (bug #6998)", async () => {
    const group = { name: "crew", members: ["root"], sessions: 3, tokensPerDay: 5000 };
    const state: State = { ...fresh(), groups: [group], invites: [{ id: "inv1", role: "user" }] };
    const n = await open(state);
    const form = control("accounts.groups")!.querySelector("form")!;
    const ana = Array.from(form.querySelectorAll<HTMLInputElement>("input[type=checkbox]"))
      .find(input => input.parentElement!.textContent!.trim() === "ana")!;
    await typeInto(form.querySelector<HTMLInputElement>("input[required]")!, "crew");
    await press(ana);
    await press(ana);
    state.groups = [{ ...group, members: ["ana", "root"] }];
    await pressAndSettle(n, control("accounts.revoke-invite.inv1"));
    const reread = ana.checked;
    await typeInto(form.querySelector<HTMLInputElement>("input[type=number]")!, "4");
    await pressAndSettle(n, form.querySelector("button"));
    expect({ reread, request: n.received[1] }).toEqual({
      reread: true,
      request: { action: "node.group.set", inputs: { group: "crew", sessions: 4 } },
    });
  });

  it("keeps a group limit typed back while its save is running (bug #6998)", async () => {
    let answer = () => {};
    const group = { name: "crew", members: ["root"], sessions: 3, tokensPerDay: 5000 };
    const state: State = { ...fresh(), groups: [group], held: new Promise(resolve => { answer = resolve; }) };
    const n = await open(state);
    const form = control("accounts.groups")!.querySelector("form")!;
    const sessions = form.querySelector<HTMLInputElement>("input[type=number]")!;
    await typeInto(form.querySelector<HTMLInputElement>("input[required]")!, "crew");
    await typeInto(sessions, "4");
    await press(form.querySelector("button"));
    await typeInto(sessions, "3");
    expect(n.received).toEqual([]);
    const before = n.events.length;
    answer();
    await settled(n, before, "node.user.list");
    expect(state.groups[0].sessions).toBe(4);
    expect(sessions.value).toBe("3");
    await pressAndSettle(n, form.querySelector("button"));
    expect(n.received[1]).toEqual({ action: "node.group.set", inputs: { group: "crew", sessions: 3 } });
  });

  const crew = { name: "crew", members: ["root"], sessions: 3, tokensPerDay: 5000 };
  const ops = { name: "ops", members: ["bob"], sessions: 1, tokensPerDay: 100 };
  /** The group form with crew's name typed in. */
  async function crewForm() {
    const form = control("accounts.groups")!.querySelector("form")!;
    const name = form.querySelector<HTMLInputElement>("input[required]")!;
    const sessions = form.querySelector<HTMLInputElement>("input[type=number]")!;
    const ana = Array.from(form.querySelectorAll<HTMLInputElement>("input[type=checkbox]"))
      .find(input => input.parentElement!.textContent!.trim() === "ana")!;
    await typeInto(name, "crew");
    return { name, sessions, ana, save: form.querySelector("button"), shown: () => [sessions.value, ana.checked] };
  }
  type CrewForm = Awaited<ReturnType<typeof crewForm>>;
  // The edit that is saved, and the same field put back to what the list showed before the save.
  const putBack = [
    ["limit", (f: CrewForm) => typeInto(f.sessions, "4"), (f: CrewForm) => typeInto(f.sessions, "3"), { sessions: 3 }, ["3", false]],
    ["member tick", (f: CrewForm) => press(f.ana), (f: CrewForm) => press(f.ana), { members: ["root"], expectedMembers: '["ana","root"]' }, ["3", false]],
  ] as const;

  it.each(putBack)("keeps a group %s put back while its save is running when the answer is lost (bug #6998)", async (_, edit, back, sent, shown) => {
    const { state, answer } = holding({ ...fresh(), groups: [crew], lost: "written" });
    const n = await open(state);
    const form = await crewForm();
    await edit(form);
    await press(form.save);
    await back(form);
    answer();
    await alerted();
    state.lost = undefined;
    expect(state.groups[0]).not.toMatchObject(crew);
    await pressAndSettle(n, control("accounts.revoke-invite.inv1"));
    expect(form.shown()).toEqual(shown);
    await pressAndSettle(n, form.save);
    expect(n.received[2]).toEqual({ action: "node.group.set", inputs: { group: "crew", ...sent } });
    expect(state.groups[0]).toMatchObject(crew);
  });

  it.each(putBack)("sends a group %s put back after the answer to its save was lost, before the list is read (bug #6998)", async (_, edit, back, sent, shown) => {
    const state: State = { ...fresh(), groups: [crew], lost: "written" };
    const n = await open(state);
    const form = await crewForm();
    await edit(form);
    await press(form.save);
    await alerted();
    state.lost = undefined;
    await back(form);
    await pressAndSettle(n, form.save);
    expect(n.received[1]).toEqual({ action: "node.group.set", inputs: { group: "crew", ...sent } });
    expect(form.shown()).toEqual(shown);
  });

  it.each(UNCONFIRMED.flatMap(lost => putBack.map(([field, ...rest]) => [field, lost, ...rest] as const)))(
    "keeps a group %s put back while its save is running when the save is %s (bug #6998)", async (_, lost, edit, back, sent, shown) => {
      const { state, answer } = holding({ ...fresh(), groups: [crew], lost });
      const n = await open(state);
      const form = await crewForm();
      await edit(form);
      await press(form.save);
      await back(form);
      answer();
      await alerted();
      state.lost = undefined;
      expect(state.groups[0]).not.toMatchObject(crew);
      await pressAndSettle(n, control("accounts.revoke-invite.inv1"));
      expect(form.shown()).toEqual(shown);
      await pressAndSettle(n, form.save);
      expect(n.received[2]).toEqual({ action: "node.group.set", inputs: { group: "crew", ...sent } });
      expect(state.groups[0]).toMatchObject(crew);
    });

  /** ana is ticked and saved, the answer is lost, and then another administrator adds bob to what the node has. */
  async function lostTickThenBob(lost: "written" | "unwritten") {
    const state: State = { ...fresh(), groups: [crew], lost };
    const n = await open(state);
    const form = await crewForm();
    await press(form.ana);
    await press(form.save);
    await alerted();
    state.lost = undefined;
    const members = [...state.groups[0].members, "bob"].sort();
    expect(members).toEqual(lost === "written" ? ["ana", "bob", "root"] : ["bob", "root"]);
    state.groups = [{ ...crew, members }];
    return { state, n, form, sent: () => n.received.filter(r => r.action === "node.group.set").at(-1)!.inputs };
  }

  it.each([
    ["unwritten", { sessions: 4 }],
    ["written", { members: ["root", "bob"], expectedMembers: '["ana","bob","root"]', sessions: 4 }],
  ] as const)("keeps another administrator's member when a tick of a lost save (%s) is undone and the group saved (bug #6998)", async (lost, changes) => {
    const { state, n, form, sent } = await lostTickThenBob(lost);
    await press(form.ana);
    await typeInto(form.sessions, "4");
    await pressAndSettle(n, form.save);
    expect(sent()).toEqual({ group: "crew", ...changes });
    expect(state.groups[0]).toMatchObject({ ...crew, members: ["bob", "root"], sessions: 4 });
  });

  it("retains a tick edit when another administrator adds a member during confirmation (bug #6998)", async () => {
    const state: State = { ...fresh(), groups: [{ ...crew, members: [] }], lost: "written" };
    const n = await open(state);
    const form = await crewForm();
    await press(form.ana);
    await press(form.save);
    await alerted();
    state.lost = undefined;
    expect(state.groups[0].members).toEqual(["ana"]);

    await press(form.ana);
    await press(form.save);
    const dialog = host.querySelector("dialog");
    expect(dialog?.textContent).toContain("Removes every member from the group.");
    state.groups[0].members.push("bob");
    const buttons = dialog!.querySelectorAll<HTMLButtonElement>(".dialog-buttons button");
    await press(buttons[buttons.length - 1]);

    expect(state.groups[0].members).toEqual(["ana", "bob"]);
    await alerted();
    expect(form.ana.checked).toBe(false);
    await pressAndSettle(n, form.save);
    expect(state.groups[0].members).toEqual(["bob"]);
  });

  it("keeps another administrator's member when a lost tick is saved again (bug #6998)", async () => {
    const { state, n, form, sent } = await lostTickThenBob("unwritten");
    await pressAndSettle(n, form.save);
    expect(sent()).toEqual({ group: "crew", members: ["root", "ana", "bob"], expectedMembers: '["bob","root"]' });
    expect(state.groups[0].members).toEqual(["ana", "bob", "root"]);
  });

  it("sends no member list while the list cannot be read after a lost tick, and keeps the edits (bug #6998)", async () => {
    const { state, n, form, sent } = await lostTickThenBob("written");
    await press(form.ana);
    await typeInto(form.sessions, "4");
    const before = n.received.length;
    state.unread = true;
    await press(form.save);
    for (let turn = 0; turn < 400 && form.save!.disabled; turn++) await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    expect(alerts()).toContain("The primary accounts store is unavailable.");
    expect(n.received).toHaveLength(before);
    expect(form.shown()).toEqual(["4", false]);
    state.unread = false;
    await pressAndSettle(n, form.save);
    expect(sent()).toEqual({ group: "crew", members: ["root", "bob"], expectedMembers: '["ana","bob","root"]', sessions: 4 });
  });

  it("takes no group edit while the list is read before a save, and goes on from that list (bug #6998)", async () => {
    const { state, n, form, sent } = await lostTickThenBob("unwritten");
    let read = () => {};
    let answer = () => {};
    state.reading = new Promise(resolve => { read = resolve; });
    state.held = new Promise(resolve => { answer = resolve; });
    await press(form.save);
    expect([form.name, form.sessions, form.ana].map(field => field.disabled)).toEqual([true, true, true]);
    read();
    for (let turn = 0; turn < 400 && form.ana.disabled; turn++) await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    // The save is running now. The list after it cannot be read, so the page goes on from what it read and sent.
    await typeInto(form.sessions, "4");
    state.unread = true;
    answer();
    await alerted();
    for (let turn = 0; turn < 400 && form.save!.disabled; turn++) await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    expect(groupRow("crew")?.[1]).toBe("root, ana, bob");
    state.unread = false;
    await press(form.ana);
    await pressAndSettle(n, form.save);
    expect(sent()).toEqual({ group: "crew", members: ["root", "bob"], expectedMembers: '["ana","bob","root"]', sessions: 4 });
  });

  it("sends a group limit emptied again after the answer to its save was lost (bug #6998)", async () => {
    const state: State = { ...fresh(), groups: [{ ...crew, sessions: null }], lost: "written" };
    const n = await open(state);
    const form = await crewForm();
    await typeInto(form.sessions, "4");
    await press(form.save);
    await alerted();
    state.lost = undefined;
    await typeInto(form.sessions, "");
    await press(form.save);
    await confirm(n);
    expect(n.received[1]).toEqual({ action: "node.group.set", inputs: { group: "crew", sessions: null } });
  });

  it.each(["unwritten", "refused"] as const)("forgets a put back group limit when the save was %s (bug #6998)", async how => {
    const { state, answer } = holding({ ...fresh(), groups: [crew], ...(how === "refused" ? { refuses: true } : { lost: how }) });
    state.invites.push({ id: "inv2", role: "user" });
    const n = await open(state);
    const form = await crewForm();
    await typeInto(form.sessions, "4");
    await press(form.save);
    await typeInto(form.sessions, "3");
    answer();
    await alerted();
    state.refuses = false;
    await pressAndSettle(n, control("accounts.revoke-invite.inv1"));
    state.groups = [{ ...crew, sessions: 5 }];
    await pressAndSettle(n, control("accounts.revoke-invite.inv2"));
    expect(form.shown()).toEqual(["5", false]);
  });

  it.each(putBack)("keeps a group %s put back during a save after the name was typed anew (bug #6998)", async (_, edit, back, sent, shown) => {
    const { state, answer } = holding({ ...fresh(), groups: [crew] });
    const n = await open(state);
    const form = await crewForm();
    await edit(form);
    await press(form.save);
    await typeInto(form.name, "crew2");
    await typeInto(form.name, "crew");
    await edit(form);
    await back(form);
    const before = n.events.length;
    answer();
    await settled(n, before, "node.user.list");
    expect(form.shown()).toEqual(shown);
    await pressAndSettle(n, form.save);
    expect(n.received[1]).toEqual({ action: "node.group.set", inputs: { group: "crew", ...sent } });
  });

  it("keeps another group's edit that equals what the running save wrote (bug #6998)", async () => {
    const { state, answer } = holding({ ...fresh(), groups: [crew, ops] });
    const n = await open(state);
    const form = await crewForm();
    await typeInto(form.sessions, "4");
    await press(form.save);
    await typeInto(form.name, "ops");
    await typeInto(form.sessions, "4");
    const before = n.events.length;
    answer();
    await settled(n, before, "node.user.list");
    expect(form.sessions.value).toBe("4");
    await pressAndSettle(n, form.save);
    expect(n.received[1]).toEqual({ action: "node.group.set", inputs: { group: "ops", sessions: 4 } });
  });

  it("drops unsaved group edits when the name moves to another group (bug #6377)", async () => {
    const state = { ...fresh(), groups: [
      { name: "crew", members: ["root"], sessions: 1, tokensPerDay: 100 },
      { name: "ops", members: ["ana"], sessions: 2, tokensPerDay: 200 },
    ] };
    const n = await open(state);
    const form = control("accounts.groups")!.querySelector("form")!;
    const name = form.querySelector<HTMLInputElement>("input[required]")!;
    const [sessions, tokens] = Array.from(form.querySelectorAll<HTMLInputElement>("input[type=number]"));
    const box = (who: string) => Array.from(form.querySelectorAll<HTMLInputElement>("fieldset input[type=checkbox]"))
      .find(input => input.parentElement!.textContent!.trim() === who)!;
    const shown = () => [sessions.value, tokens.value, box("root").checked, box("ana").checked];
    const editCrew = async () => {
      await typeInto(name, "crew");
      await typeInto(sessions, "9");
      await typeInto(tokens, "");
      await act(async () => box("root").click());
    };

    // Never submitted.
    await editCrew();
    await typeInto(name, "ops");
    expect(shown()).toEqual(["2", "200", false, true]);

    // Cancelled in the confirmation of the clears.
    await editCrew();
    await press(form.querySelector<HTMLElement>("button"));
    await press(host.querySelector<HTMLElement>("dialog .dialog-buttons button"));
    expect(host.querySelector("dialog")).toBeNull();
    await typeInto(name, "ops");
    expect(shown()).toEqual(["2", "200", false, true]);

    // Away into a name that is no group, and back: the saved group shows again.
    await editCrew();
    await typeInto(name, "crew2");
    await typeInto(name, "crew");
    expect(shown()).toEqual(["1", "100", true, false]);

    await typeInto(name, "ops");
    await typeInto(sessions, "5");
    await pressAndSettle(n, form.querySelector<HTMLElement>("button"));
    expect(n.received).toEqual([{ action: "node.group.set", inputs: { group: "ops", sessions: 5 } }]);
  });

  it("keeps what was picked for a group that is not saved yet while its name is typed (bug #6377)", async () => {
    const state = fresh();
    const n = await open(state);
    const form = control("accounts.groups")!.querySelector("form")!;
    const name = form.querySelector<HTMLInputElement>("input[required]")!;
    const ana = Array.from(form.querySelectorAll<HTMLInputElement>("fieldset input[type=checkbox]"))
      .find(input => input.parentElement!.textContent!.trim() === "ana")!;
    await act(async () => ana.click());
    await typeInto(name, "ne");
    await typeInto(name, "new");
    await pressAndSettle(n, form.querySelector<HTMLElement>("button"));
    expect(n.received).toEqual([{ action: "node.group.set", inputs: { group: "new", members: ["ana"], expectedMembers: "[]" } }]);
  });

  it("does not tick an account whose name every object inherits (bug #6377)", async () => {
    const names = ["constructor", "__proto__"];
    const state = { ...fresh(), groups: [{ name: "crew", members: ["root"], sessions: 1, tokensPerDay: 100 }] };
    state.people.push(...names.map(name => person(name)));
    const n = await open(state);
    const form = control("accounts.groups")!.querySelector("form")!;
    const box = (who: string) => Array.from(form.querySelectorAll<HTMLInputElement>("fieldset input[type=checkbox]"))
      .find(input => input.parentElement!.textContent!.trim() === who)!;

    await typeInto(form.querySelector<HTMLInputElement>("input[required]")!, "crew");
    expect(names.map(name => box(name).checked)).toEqual([false, false]);
    await typeInto(form.querySelector<HTMLInputElement>("input[type=number]")!, "4");
    await pressAndSettle(n, form.querySelector<HTMLElement>("button"));
    expect(n.received).toEqual([{ action: "node.group.set", inputs: { group: "crew", sessions: 4 } }]);

    // A tick on such a name is still an edit.
    for (const name of names) await act(async () => box(name).click());
    expect(names.map(name => box(name).checked)).toEqual([true, true]);
    await pressAndSettle(n, form.querySelector<HTMLElement>("button"));
    expect(n.received[1]).toMatchObject({ action: "node.group.set" });
    expect([...(n.received[1].inputs.members as string[])].sort()).toEqual(["__proto__", "constructor", "root"]);
  });

  it("creates, changes and removes a group with the groups form and its table button", async () => {
    const state = { ...fresh(), groups: [{ name: "crew", members: ["root"], sessions: 1, tokensPerDay: 100 }] };
    const n = await open(state);
    const { received } = n;
    const form = control("accounts.groups")!.querySelector("form")!;
    const [sessions, tokens] = Array.from(form.querySelectorAll<HTMLInputElement>("input[type=number]"));
    const fill = async (name: string, members: string[], most: string, daily: string) => {
      await typeInto(form.querySelector<HTMLInputElement>("input[required]")!, name);
      for (const box of Array.from(form.querySelectorAll<HTMLInputElement>("fieldset input[type=checkbox]"))) {
        if (box.checked !== members.includes(box.parentElement!.textContent!.trim())) await act(async () => box.click());
      }
      await typeInto(sessions, most);
      await typeInto(tokens, daily);
      await pressAndSettle(n, form.querySelector<HTMLElement>("button"));
    };

    await fill("team-a", ["ana"], "2", "7000");
    expect(received).toEqual([{ action: "node.group.set", inputs: { group: "team-a", members: ["ana"], expectedMembers: "[]", sessions: 2, tokensPerDay: 7000 } }]);
    expect(groupRow("team-a")).toEqual(["team-a", "ana", "2 sessions · 7000 tokens / day"]);
    expect([groupOf("ana"), groupOf("bob")]).toEqual(["team-a", "—"]);

    await fill("team-a", ["ana", "bob"], "4", "9000");
    expect(received[1]).toEqual({ action: "node.group.set", inputs: { group: "team-a", members: ["ana", "bob"], expectedMembers: '["ana"]', sessions: 4, tokensPerDay: 9000 } });
    expect(groupRow("team-a")).toEqual(["team-a", "ana, bob", "4 sessions · 9000 tokens / day"]);
    expect(groupOf("bob")).toBe("team-a");

    await press(control("accounts.remove-group.team-a"));
    await confirm(n);
    expect(received[2]).toMatchObject({ action: "node.group.remove", inputs: { group: "team-a" } });
    expect(groupRow("team-a")).toBeNull();
    expect(groupRow("crew")).toEqual(["crew", "root", "1 sessions · 100 tokens / day"]);
    expect([groupOf("ana"), groupOf("bob"), groupOf("root")]).toEqual(["—", "—", "crew"]);
  });

  it("turns the feedback pages with Older and goes back to the first with Newest", async () => {
    const entry = (id: string) => ({ id, username: "ada", text: `note ${id}` });
    const pages: Record<string, unknown> = {
      "0": { entries: [entry("a1")], next: 8 },
      "8": { entries: [entry("b1")], next: 16 },
      "16": { entries: [entry("c1")], next: null },
    };
    const asked: string[] = [];
    const idle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 20)); });
    const realFetch = globalThis.fetch;
    localStorage.setItem("ragon.account.token", "fixture-token");
    globalThis.fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = new URL(String(input), "http://node.test");
      if (url.pathname !== "/ragon/v1/feedback") return realFetch(input, init);
      const offset = url.searchParams.get("offset") ?? "";
      expect(new Headers(init?.headers).get("authorization")).toBe("Bearer fixture-token");
      asked.push(offset);
      return new Response(JSON.stringify(pages[offset]), { headers: { "content-type": "application/json" } });
    };
    try {
      await open(fresh());
      await idle();
      const feedback = () => host.querySelector('section[aria-label="Feedback"]')!;
      const notes = () => [...feedback().querySelectorAll("li p")].map(item => item.textContent);
      const buttons = () => [...feedback().querySelectorAll("button")].map(item => item.textContent);
      const turn = async (label: string) => {
        await press([...feedback().querySelectorAll("button")].find(item => item.textContent === label)!);
        await idle();
      };
      expect([asked, notes(), buttons()]).toEqual([["0"], ["note a1"], ["Older feedback"]]);
      await turn("Older feedback");
      expect([asked, notes(), buttons()]).toEqual([["0", "8"], ["note b1"], ["Newest feedback", "Older feedback"]]);
      await turn("Older feedback");
      expect([asked, notes(), buttons()]).toEqual([["0", "8", "16"], ["note c1"], ["Newest feedback"]]);
      await turn("Newest feedback");
      expect([asked, notes(), buttons()]).toEqual([["0", "8", "16", "0"], ["note a1"], ["Older feedback"]]);
    } finally {
      globalThis.fetch = realFetch;
      localStorage.removeItem("ragon.account.token");
    }
  });
});

describe("settings belong to the account, not to its name (#6298)", () => {
  const ids = (ana: string): Person[] => [person("root", "admin"), { ...person("ana"), userId: ana }, { ...person("bob"), userId: "b".repeat(32) }];
  const ANA = "a".repeat(32);
  const NEXT = "c".repeat(32);
  /** Saves another group: the page reads the accounts again after it. */
  const reread = async (n: Awaited<ReturnType<typeof open>>) => {
    const form = control("accounts.groups")!.querySelector("form")!;
    await typeInto(form.querySelector<HTMLInputElement>("input[required]")!, "other");
    await typeInto(form.querySelector<HTMLInputElement>("input[type=number]")!, "1");
    await pressAndSettle(n, form.querySelector<HTMLElement>("button"));
  };

  it("sends the ID of the account with its limits and with the members", async () => {
    const n = await open({ ...fresh(), people: ids(ANA) });
    await select("ana");
    await typeInto(control("accounts.person-max-sessions") as HTMLInputElement, "4");
    await pressAndSettle(n, control("accounts.person-save-limits"));
    const form = control("accounts.groups")!.querySelector("form")!;
    await typeInto(form.querySelector<HTMLInputElement>("input[required]")!, "crew");
    await act(async () => form.querySelectorAll<HTMLElement>("fieldset input")[1].click());
    await pressAndSettle(n, form.querySelector<HTMLElement>("button"));
    expect(n.received).toEqual([
      { action: "node.user.limits", inputs: { name: "ana", userId: ANA, sessions: 4 } },
      { action: "node.group.set", inputs: { group: "crew", members: ["ana"], memberIds: [ANA], expectedMembers: "[]" } },
    ]);
  });

  it("drops what was typed for an account when its name belongs to another one", async () => {
    const state: State = { ...fresh(), people: ids(ANA) };
    const n = await open(state);
    await select("ana");
    await typeInto(control("accounts.person-max-sessions") as HTMLInputElement, "4");
    state.people = ids(NEXT);
    await reread(n);
    expect(control("accounts.person-detail")).toBeNull();
    await select("ana");
    expect((control("accounts.person-max-sessions") as HTMLInputElement).value).toBe("");
    expect(n.received.map(r => r.action)).toEqual(["node.group.set"]);
  });

  it("gives or drops what an older release kept by name only after the admin confirms", async () => {
    const none = { sessions: null, tokensPerDay: null };
    const n = await open({ ...fresh(), people: ids(ANA), setAside: [
      { name: "ana", userId: ANA, group: "crew", ...none, sessions: 2 },
      { name: "bob", userId: "b".repeat(32), group: null, ...none, tokensPerDay: 50 },
      { name: "gone", userId: null, group: "crew", ...none },
    ] });
    expect(control("accounts.set-aside")!.textContent).toContain("No account has this name now.");
    expect(control("accounts.set-aside-give.gone")).toBeNull();
    await press(control("accounts.set-aside-give.ana"));
    expect(n.received).toEqual([]);
    await confirm(n);
    await press(control("accounts.set-aside-drop.bob"));
    await confirm(n);
    expect(n.received).toEqual([
      { action: "node.user.limits", inputs: { name: "ana", userId: ANA, setAside: "give" } },
      { action: "node.user.limits", inputs: { name: "bob", userId: "b".repeat(32), setAside: "drop" } },
    ]);
  });
});
