// @vitest-environment happy-dom
// The search box, the filters, the sorting headers, the pager and the one-time key's Copy button on the real Keys
// page over the app's own transport; only the node's answers are stood in for.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AdminPage } from "../../AdminShell";
import { connectAdmin } from "../../production";
import type { NodeInfo, Session } from "../../transport";
import { confirmDialog, fakeNode, PRIMARY, typeInto } from "../fakeNode.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const node: NodeInfo = { id: PRIMARY, name: "Primary", state: "online" };
const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false } as Session;

const ANNA = "a".repeat(32);
const BOB = "b".repeat(32);
const hex = (n: number) => n.toString(16).padStart(32, "0");
const at = (iso: string) => Date.parse(iso) / 1000;
const userKey = (n: number, name: string, username: string, lastUse: string | null) => ({
  selector: `${username === "anna" ? ANNA : BOB}:${hex(n)}`, username, name, status: "active", created: at("2026-01-01T00:00:00Z"), lastUse: lastUse && at(lastUse),
});
const KEYS = [
  userKey(1, "key10", "anna", "2026-03-01T00:00:00Z"),
  userKey(2, "key2", "bob", null),
  userKey(3, "Laptop", "anna", "2026-05-01T00:00:00Z"),
  { accountId: BOB, keyId: hex(4), username: "bob", name: "old-phone", status: "revoked", revokedAt: at("2026-02-01T00:00:00Z"), created: null, lastUse: at("2026-01-15T00:00:00Z") },
];
const ADMIN_KEYS = [
  { key: "nightly", username: "bob", accountId: "bob", actions: ["night.status"], created: null, expires: at("2096-01-01T00:00:00Z"), lastUse: at("2026-04-01T00:00:00Z"), revocable: true },
  { key: "stale-bot", username: "anna", accountId: "anna", actions: [], created: null, expires: at("2026-01-02T00:00:00Z"), lastUse: null, revocable: true },
];

let host: HTMLDivElement;
let root: Root;
let keys: object[];
let adminKeys: object[];
let fake: ReturnType<typeof fakeNode>;

const names = () => [...host.querySelectorAll("table.admin-keys-table tbody th")].map(cell => cell.textContent);
const count = () => host.querySelector('[data-admin-control="keys.count"]')!.textContent;
/** The one button a person finds under this text. */
const button = (name: string, within: ParentNode = host) => {
  const found = [...within.querySelectorAll("button")].filter(item => item.textContent === name);
  expect(found, `button ${name}`).toHaveLength(1);
  return found[0];
};
const press = (name: string) => act(async () => button(name).click());
const choose = (label: string, option: string) => act(async () => {
  const select = host.querySelector<HTMLSelectElement>(`select[aria-label="${label}"]`)!;
  const wanted = [...select.options].find(each => each.textContent === option);
  expect(wanted, `option ${option}`).toBeDefined();
  select.value = wanted!.value;
  select.dispatchEvent(new Event("change", { bubbles: true }));
});
const search = (text: string) => typeInto(host.querySelector<HTMLInputElement>('input[aria-label="Filter API keys"]')!, text);

async function show(): Promise<void> {
  fake = fakeNode({
    risks: { "cert.list": "read", "admin.key.mint": "danger", "admin.key.revoke": "danger", "night.status": "read" },
    read: action => action === "cert.list" ? { nodeId: PRIMARY, certificates: [], regularKeys: keys, adminKeys } : undefined,
    act(action, inputs) {
      if (action !== "admin.key.mint") throw new Error(`unexpected ${action}`);
      adminKeys = [...adminKeys, { key: inputs.name, username: "root", accountId: "root", actions: inputs.actions, created: null, expires: at("2096-01-01T00:00:00Z"), lastUse: null, revocable: true }];
      return { summary: "", once: { key: "rgn-admin-once-7Q" } };
    },
  });
  const send: typeof fake.send = async message => {
    const reply = await fake.send(message);
    if ((message as Record<string, unknown>).type !== "admin/catalogue") return reply;
    // An Admin key may only be given an action the node says needs no root.
    const { actions } = reply.body as { actions: Record<string, object> };
    return { ...reply, body: { actions: { ...actions, "night.status": { ...actions["night.status"], root: "none" } } } };
  };
  const transport = await connectAdmin(send, true);
  await act(async () => root.render(<AdminPage area="keys" {...{ node, session, transport }} openJob={() => {}} />));
  await vi.waitFor(async () => { await act(async () => {}); expect(names()).not.toHaveLength(0); });
}

beforeEach(() => {
  keys = KEYS;
  adminKeys = ADMIN_KEYS;
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

const ALL = ["key10", "key2", "Laptop", "old-phone", "nightly", "stale-bot"];

describe("the Keys page's search box (#3448)", () => {
  it.each([
    ["a key's name, in either case", "LAP", ["Laptop"]],
    ["an owner", " bob ", ["key2", "old-phone", "nightly"]],
    ["an action the key may run", "night.status", ["nightly"]],
    ["a status", "revoked", ["old-phone"]],
  ])("keeps the rows that match %s", async (_what, typed, left) => {
    await show();
    expect(names()).toEqual(ALL);
    await search(typed);
    expect(names()).toEqual(left);
    expect(count()).toBe(`Showing ${left.length} of 6 API keys`);
  });

  it("says when nothing matches and offers the way back", async () => {
    await show();
    await search("nobody");
    expect(names()).toEqual([]);
    expect(count()).toBe("0 of 6 API keys");
    await act(async () => host.querySelector<HTMLButtonElement>('[role="status"] button')!.click());
    expect(names()).toEqual(ALL);
    expect(host.querySelector<HTMLInputElement>('input[aria-label="Filter API keys"]')!.value).toBe("");
  });
});

describe("the Keys page's filters (#3453)", () => {
  it.each([
    ["Scope", "User API", ["key10", "key2", "Laptop", "old-phone"]],
    ["Scope", "Admin API", ["nightly", "stale-bot"]],
    ["Status", "Active", ["key10", "key2", "Laptop", "nightly"]],
    ["Status", "Revoked", ["old-phone"]],
    ["Status", "Expired", ["stale-bot"]],
  ])("%s: %s", async (label, option, left) => {
    await show();
    await choose(label, option);
    expect(names()).toEqual(left);
  });

  it("combine, and Clear filters takes all of them and the search away", async () => {
    await show();
    expect([...host.querySelectorAll("button")].map(each => each.textContent)).not.toContain("Clear filters");
    await choose("Scope", "User API");
    await choose("Status", "Active");
    await search("key");
    expect(names()).toEqual(["key10", "key2"]);
    await press("Clear filters");
    expect(names()).toEqual(ALL);
    expect([...host.querySelectorAll(".admin-table-toolbar select")].map(each => (each as HTMLSelectElement).value)).toEqual(["all", "all"]);
    expect([...host.querySelectorAll("button")].map(each => each.textContent)).not.toContain("Clear filters");
  });
});

describe("the Keys page's column headers (#3458)", () => {
  const header = (label: string) => [...host.querySelectorAll<HTMLElement>("table.admin-keys-table thead th")].find(cell => cell.textContent!.startsWith(label))!;
  it.each([
    ["Name", ["key2", "key10", "Laptop", "nightly", "old-phone", "stale-bot"], ["stale-bot", "old-phone", "nightly", "Laptop", "key10", "key2"]],
    // Keys of one owner stay in the order the node gave them.
    ["Owner", ["key10", "Laptop", "stale-bot", "key2", "old-phone", "nightly"], ["key2", "old-phone", "nightly", "key10", "Laptop", "stale-bot"]],
    // A key never used comes last both ways.
    ["Last use", ["old-phone", "key10", "nightly", "Laptop", "key2", "stale-bot"], ["Laptop", "nightly", "key10", "old-phone", "key2", "stale-bot"]],
    ["Expiry / status", ["key10", "key2", "Laptop", "nightly", "stale-bot", "old-phone"], ["old-phone", "stale-bot", "nightly", "key10", "key2", "Laptop"]],
  ])("%s sorts up at the first press and down at the second", async (label, up, down) => {
    await show();
    expect(header(label).getAttribute("aria-sort")).toBe("none");
    await act(async () => header(label).querySelector("button")!.click());
    expect(names()).toEqual(up);
    expect(header(label).getAttribute("aria-sort")).toBe("ascending");
    await act(async () => header(label).querySelector("button")!.click());
    expect(names()).toEqual(down);
    expect(header(label).getAttribute("aria-sort")).toBe("descending");
  });

  it("Scope puts the Admin keys on one side", async () => {
    await show();
    await act(async () => header("Scope").querySelector("button")!.click());
    expect(new Set(names().slice(0, 2))).toEqual(new Set(["nightly", "stale-bot"]));
    await act(async () => header("Scope").querySelector("button")!.click());
    expect(names().slice(0, 4)).toEqual(["key10", "key2", "Laptop", "old-phone"]);
  });
});

describe("the Keys page's pager (#3461)", () => {
  const thirty = Array.from({ length: 30 }, (_, n) => `k${String(n + 1).padStart(2, "0")}`);
  beforeEach(async () => {
    keys = thirty.map((name, n) => userKey(n + 1, name, n < 28 ? "anna" : "bob", null));
    adminKeys = [];
    await show();
  });

  it("goes to the next 25 keys and back, and stops at both ends", async () => {
    expect(names()).toEqual(thirty.slice(0, 25));
    expect(count()).toBe("Showing 1–25 of 30 API keys");
    expect(button("Previous page").disabled).toBe(true);
    await press("Next page");
    expect(names()).toEqual(thirty.slice(25));
    expect(count()).toBe("Showing 26–30 of 30 API keys");
    expect(button("Next page").disabled).toBe(true);
    await press("Previous page");
    expect(names()).toEqual(thirty.slice(0, 25));
  });

  it.each<[string, () => Promise<void>, string[]]>([
    ["a search", () => search("anna"), thirty.slice(0, 25)],
    ["a filter", () => choose("Status", "Active"), thirty.slice(0, 25)],
    ["a sort", () => act(async () => host.querySelector<HTMLButtonElement>("table.admin-keys-table thead button")!.click()), thirty.slice(0, 25)],
  ])("starts again from the first page after %s", async (_what, change, first) => {
    await press("Next page");
    await change();
    expect(names()).toEqual(first);
  });
});

describe("the one-time key's Copy button (#3464)", () => {
  /** Makes an Admin key the way an admin does, up to the dialog that shows it once. */
  async function mint(): Promise<HTMLElement> {
    await show();
    const form = host.querySelector<HTMLElement>('section.admin-action')!;
    await typeInto(form.querySelector<HTMLInputElement>('[data-ask-id="admin.key.mint.name"]')!, "audit");
    await typeInto(form.querySelector<HTMLInputElement>('[data-ask-id="admin.key.mint.expires"]')!, "7d");
    await act(async () => {
      const actions = form.querySelector<HTMLSelectElement>("select[multiple]")!;
      [...actions.options].find(each => each.textContent === "night.status")!.selected = true;
      actions.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await act(async () => form.querySelector<HTMLButtonElement>('button[data-ask-id="admin.key.mint"]')!.click());
    await confirmDialog(fake, "Primary", "cert.list");
    expect(fake.received).toEqual([{ action: "admin.key.mint", inputs: { name: "audit", scope: "read", actions: ["night.status"], expires: "7d" }, stepUp: "proof-pw" }]);
    await vi.waitFor(() => expect(host.querySelector("dialog output")?.textContent).toBe("rgn-admin-once-7Q"));
    return host.querySelector<HTMLElement>("dialog")!;
  }

  it("puts the key on the clipboard, says so, and the key is gone once the dialog closes", async () => {
    const clipboard: string[] = [];
    vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText: async (text: string) => { clipboard.push(text); } } });
    const dialog = await mint();
    expect(clipboard).toEqual([]);
    await act(async () => button("Copy key", dialog).click());
    expect(clipboard).toEqual(["rgn-admin-once-7Q"]);
    expect(dialog.querySelector('section [role="status"]')?.textContent).toMatch(/copied/i);
    await act(async () => button("Close", dialog).click());
    expect(host.textContent).not.toContain("rgn-admin-once-7Q");
    expect(names()).toContain("audit");
  });

  it("gives the key to copy by hand when the clipboard refuses", async () => {
    vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText: async () => { throw new Error("denied"); } } });
    document.execCommand = () => false;
    const dialog = await mint();
    await act(async () => button("Copy key", dialog).click());
    expect(dialog.querySelector('section [role="alert"]')).not.toBeNull();
    expect(dialog.querySelector<HTMLInputElement>("section input[readonly]")!.value).toBe("rgn-admin-once-7Q");
  });
});
