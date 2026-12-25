// @vitest-environment happy-dom
// The selected row in the Ask box's context (ask-conf DECISION, spec rows that say "this group", "this account"):
// the row control the administrator last focused or pressed on the page, its kind and its object, on both hosts
// (the box is the same component in the web page and the desktop app).
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AdminLayout } from "../AdminShell";
import { presentedActions } from "../production";
import { mockPrimary, previewActions, type AdminTransport, type Session } from "../transport";
import { askRow, rowKinds, selectedRow } from "./anchors";
import { sources } from "./mountedSources";
import type { AskAnswerPort, AskContext } from "./port";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };

function control(attributes: object, inner = false): Element {
  const button = document.createElement("button");
  for (const [name, value] of Object.entries(attributes)) button.setAttribute(name, String(value));
  if (!inner) return button;
  const span = document.createElement("span");
  button.append(span);
  return span;
}

describe("selectedRow", () => {
  it("reads the kind from the control's id and the object from its row, on its own page only", () => {
    expect(selectedRow(control(askRow("accounts", "node.group.remove", "eng")), "accounts")).toEqual({ kind: "group", id: "eng" });
    expect(selectedRow(control(askRow("accounts", "node.user.remove", "ana"), true), "accounts")).toEqual({ kind: "account", id: "ana" });
    expect(selectedRow(control(askRow("dashboard", "fleet.tag.remove", "gpu", "node-2")), "dashboard"))
      .toEqual({ kind: "tag", id: "gpu", node: "node-2" });
    // Another page's row, a control with no known kind, a plain control, an unreadable id: no row.
    expect(selectedRow(control(askRow("accounts", "node.group.remove", "eng")), "keys")).toBeUndefined();
    expect(selectedRow(control(askRow("accounts", "node.user.rename", "ana")), "accounts")).toBeUndefined();
    expect(selectedRow(control({ "data-ask-id": "node.user.invite", "data-ask-page": "accounts" }), "accounts")).toBeUndefined();
    expect(selectedRow(control(askRow("accounts", "node.user.remove", "a\nb")), "accounts")).toBeUndefined();
    expect(selectedRow(control(askRow("accounts", "node.user.remove", "x".repeat(257))), "accounts")).toBeUndefined();
  });

  it("keeps a row id shaped like a credential out of the context", () => {
    expect(selectedRow(control(askRow("keys", "node.user.stop", "sk-ragon-0123456789abcdef0123456789abcdef")), "keys")).toBeUndefined();
  });

  it("knows the kind of every row control the pages register", () => {
    const calls = Object.entries(sources).flatMap(([path, text]) =>
      [...text.matchAll(/askRow\(\s*"([a-z]+)",\s*"([^"]+)"/g)].map(match => ({ path, id: match[2] })));
    expect(calls.length).toBeGreaterThanOrEqual(10);
    for (const call of calls) expect(Object.hasOwn(rowKinds, call.id), `${call.path}: ${call.id}`).toBe(true);
  });
});

/** The preview primary with an accounts page that has a user and a group, and every presented action. */
function accountsFleet(): AdminTransport {
  const base = mockPrimary();
  const reads: Record<string, unknown> = {
    "node.user.list": { users: [
      { username: "sample-account", role: "admin", created: 1, devices: [], sessions: [], channels: [] },
      { username: "ana", role: "user", created: 1, group: "eng", devices: [], sessions: [], channels: [] },
    ], removed: [], keys: [], keysUnavailable: false },
    "node.user.invites": { invites: [] },
    "node.group.list": { groups: [{ name: "eng", members: ["ana"], sessions: 4, tokensPerDay: 50000 }], fleet: { sessions: 8, tokensPerDay: 100000 } },
  };
  return {
    ...base,
    preview: false,
    catalogue: node => {
      const own = base.catalogue(node);
      return [...own, ...[...presentedActions(), ...previewActions()].filter(action => !own.some(entry => entry.id === action.id))];
    },
    read: (node, action, args) => action in reads ? Promise.resolve(reads[action]) : base.read(node, action, args),
  };
}

const settle = async () => {
  for (let round = 0; round < 6; round += 1) await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); });
};

describe("the context the box sends", () => {
  const roots: Root[] = [];
  afterEach(() => { for (const root of roots.splice(0)) act(() => root.unmount()); document.body.innerHTML = ""; });

  it("carries the row last focused or pressed on the page, and drops it on another control, page or node", async () => {
    const asked: AskContext[] = [];
    const answer: AskAnswerPort = { ask: vi.fn(async (_question: string, context: AskContext) => { asked.push(context); return { kind: "answer" as const, text: "ok" }; }) };
    const ask = { answer };
    const transport = accountsFleet();
    const container = document.createElement("div");
    document.body.append(container);
    const root = createRoot(container);
    roots.push(root);
    await act(async () => { root.render(h(AdminLayout, { session: admin, transport, modes: null, phone: false, initialArea: "accounts", ask })); });
    await settle();
    const find = (selector: string) => {
      const found = container.querySelector<HTMLElement>(selector);
      if (!found) throw new Error(`missing ${selector}`);
      return found;
    };
    const question = async (words: string) => {
      const input = find('[data-testid="ask-input"]') as HTMLTextAreaElement;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, words);
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => { input.form!.requestSubmit(); });
      await settle();
      return asked.at(-1)!;
    };
    const press = async (element: HTMLElement) => {
      await act(async () => { element.dispatchEvent(new Event("pointerdown", { bubbles: true })); });
    };
    const focus = async (element: HTMLElement) => {
      await act(async () => { element.dispatchEvent(new FocusEvent("focusin", { bubbles: true })); });
    };

    // A group's Remove pressed, then the box opened with its own button: the group goes with the question.
    await press(find('[data-ask-id="node.group.remove"][data-ask-row="eng"]'));
    const opener = find('[data-testid="ask-open"]');
    await press(opener);
    await act(async () => { opener.click(); });
    await settle();
    expect((await question("Who is in this group?")).row).toEqual({ kind: "group", id: "eng" });
    // Focus inside the box keeps it.
    await focus(find('[data-testid="ask-input"]'));
    expect((await question("And how many sessions?")).row).toEqual({ kind: "group", id: "eng" });

    // An account's Remove focused by keyboard: that account instead.
    // The Accounts page keeps a person's Remove in that person's details, opened from their table row.
    await act(async () => { find('[data-admin-control="accounts-people.select.ana"]').click(); });
    await settle();
    await focus(find('[data-ask-id="node.user.remove"][data-ask-row="ana"]'));
    expect((await question("Remove this account.")).row).toEqual({ kind: "account", id: "ana" });

    // Any other page control means no row is selected.
    await press(find('[data-ask-id="node.user.invite"]'));
    expect((await question("What does this do?"))).not.toHaveProperty("row");

    // A row, then another node: the row belonged to the old node.
    await press(find('[data-ask-id="node.user.remove"][data-ask-row="ana"]'));
    const select = container.querySelector<HTMLSelectElement>("main select")!;
    const other = Array.from(select.options).find(option => option.value !== select.value);
    expect(other).toBeDefined();
    await act(async () => {
      select.value = other!.value;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await settle();
    expect((await question("Remove this account."))).not.toHaveProperty("row");
  });
});
