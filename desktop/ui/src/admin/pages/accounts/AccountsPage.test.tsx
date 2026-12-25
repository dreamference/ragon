// @vitest-environment happy-dom
// The Admin Accounts page, rendered and pressed: each button goes through the real admin transport to a
// stand-in node that keeps the accounts, so what is asserted is the request the node received and the list
// the page shows after it re-reads (test-gap #3091 #3108 #3097 #3079 #3064 #3069).
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { connectAdmin } from "../../production";
import type { AdminTransport, NodeInfo, Session } from "../../transport";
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
interface Person { username: string; role: "user" | "admin"; limits: Limits }
interface State {
  people: Person[]; removed: Array<{ name: string; selector: string }>;
  invites: Array<{ id: string; role: "user" | "admin" }>; groups: Array<{ name: string; members: string[] } & Limits>;
}
const person = (username: string, role: "user" | "admin" = "user"): Person => ({ username, role, limits: { sessions: null, tokensPerDay: null } });

function server(state: State) {
  const none: Limits = { sessions: null, tokensPerDay: null };
  return fakeNode({
    risks: RISKS,
    read(action) {
      if (action === "node.user.list") {
        return {
          users: state.people.map(p => ({ username: p.username, role: p.role, created: 1_700_000_000, limits: p.limits, effectiveLimits: p.limits })),
          removed: state.removed.map(r => ({ name: r.name, selector: r.selector, keptUntil: 1_900_000_000 })),
          keys: [], fleetLimits: none,
        };
      }
      if (action === "node.user.invites") return { invites: state.invites.map(i => ({ ...i, expires: 1_900_000_000 })) };
      if (action === "node.group.list") return { groups: state.groups, fleet: none };
      return undefined;
    },
    act(action, inputs): Outcome {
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
      else if (action === "node.user.limits") who().limits = { sessions: (inputs.sessions as number) ?? null, tokensPerDay: (inputs.tokensPerDay as number) ?? null };
      else if (action === "node.user.promote") who().role = "admin";
      else if (action === "node.user.demote") who().role = "user";
      else if (action === "node.group.set") {
        const group = String(inputs.group);
        const next = { name: group, members: (inputs.members as string[] | undefined) ?? [], sessions: (inputs.sessions as number) ?? null, tokensPerDay: (inputs.tokensPerDay as number) ?? null };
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
  const transport: AdminTransport = await connectAdmin(node_.send, true);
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
    await typeInto(control("accounts.person-max-sessions") as HTMLInputElement, "3");
    await typeInto(control("accounts.person-max-tokens") as HTMLInputElement, "5000");
    await pressAndSettle(n, control("accounts.person-save-limits"));
    expect(received).toEqual([{ action: "node.user.limits", inputs: { name: "bob", sessions: 3, tokensPerDay: 5000 } }]);
    expect(state.people.find(p => p.username === "bob")!.limits).toEqual({ sessions: 3, tokensPerDay: 5000 });
    expect((control("accounts.person-max-sessions") as HTMLInputElement).value).toBe("3");
    expect((control("accounts.person-max-tokens") as HTMLInputElement).value).toBe("5000");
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

  it("creates, changes and removes a group with the groups form and its table button", async () => {
    const state = fresh();
    const n = await open(state);
    const { received } = n;
    const form = control("accounts.groups")!;
    await typeInto(form.querySelector<HTMLInputElement>("form input[required]")!, "team-a");
    await act(async () => Array.from(form.querySelectorAll<HTMLInputElement>("fieldset input[type=checkbox]")).find(c => c.parentElement?.textContent?.trim() === "ana")!.click());
    await typeInto(form.querySelectorAll<HTMLInputElement>("form input[type=number]")[0], "2");
    await pressAndSettle(n, form.querySelector<HTMLElement>("form button"));
    expect(received).toEqual([{ action: "node.group.set", inputs: { group: "team-a", members: ["ana"], sessions: 2 } }]);
    expect(state.groups).toEqual([{ name: "team-a", members: ["ana"], sessions: 2, tokensPerDay: null }]);
    expect(control("accounts.remove-group.team-a")).toBeTruthy();

    await typeInto(form.querySelector<HTMLInputElement>("form input[required]")!, "team-a");
    await act(async () => Array.from(form.querySelectorAll<HTMLInputElement>("fieldset input[type=checkbox]")).find(c => c.parentElement?.textContent?.trim() === "bob")!.click());
    await pressAndSettle(n, form.querySelector<HTMLElement>("form button"));
    expect(received[1].inputs.group).toBe("team-a");
    expect(state.groups[0].members).toEqual(expect.arrayContaining(["bob"]));

    await press(control("accounts.remove-group.team-a"));
    await confirm(n);
    expect(received[2]).toMatchObject({ action: "node.group.remove", inputs: { group: "team-a" } });
    expect(state.groups).toEqual([]);
    expect(control("accounts.remove-group.team-a")).toBeNull();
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
