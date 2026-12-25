// @vitest-environment happy-dom
// Unit tests of the Ask box's anchors: registration helpers, row selection, destination lookup and "take me there".
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  anchorLabel, anchorSelector, askAnchor, askRow, findAnchor, HIGHLIGHT_CLASS, HIGHLIGHT_MS, rowKinds, selectedRow,
  takeMeThere, type AskNavigator,
} from "./anchors";

const html = (markup: string): HTMLElement => {
  const root = document.createElement("div");
  root.innerHTML = markup;
  document.body.append(root);
  return root;
};

beforeEach(() => { document.body.innerHTML = ""; });

describe("askAnchor and askRow", () => {
  it("omits the node attribute when none is given", () => {
    expect(askAnchor("accounts", "node.user.promote")).toEqual({ "data-ask-id": "node.user.promote", "data-ask-page": "accounts" });
  });
  it("carries node and row", () => {
    expect(askRow("accounts", "node.user.purge", "acct-1", "node-a")).toEqual({
      "data-ask-id": "node.user.purge", "data-ask-page": "accounts", "data-ask-node": "node-a", "data-ask-row": "acct-1",
    });
  });
});

describe("selectedRow", () => {
  const row = (id: string, row: string, extra = ""): string =>
    `<ul><li><button data-ask-page="accounts" data-ask-id="${id}" data-ask-row="${row}" ${extra}><span>x</span></button></li></ul>`;
  it("names the row of the nearest known control", () => {
    const root = html(row("node.user.purge", "acct-1", 'data-ask-node="node-a"'));
    expect(selectedRow(root.querySelector("span")!, "accounts")).toEqual({ kind: rowKinds["node.user.purge"], id: "acct-1", node: "node-a" });
  });
  it("fails closed for another page, an unknown id or a missing row", () => {
    const root = html(row("node.user.purge", "acct-1") + row("unknown.id", "r") + "<p>plain</p>");
    expect(selectedRow(root.querySelector("span")!, "jobs")).toBeUndefined();
    expect(selectedRow(root.querySelectorAll("span")[1], "accounts")).toBeUndefined();
    expect(selectedRow(root.querySelector("p")!, "accounts")).toBeUndefined();
  });
  it("rejects control characters in the row id", () => {
    const root = html(row("node.user.purge", "bad&#10;id"));
    expect(selectedRow(root.querySelector("span")!, "accounts")).toBeUndefined();
  });
});

describe("anchorSelector", () => {
  it("escapes quotes and adds the node", () => {
    expect(anchorSelector({ page: "jobs", control: 'a"b' })).toBe('[data-ask-page="jobs"][data-ask-id="a\\"b"]');
    expect(anchorSelector({ page: "jobs", control: "c" }, "n")).toBe('[data-ask-page="jobs"][data-ask-id="c"][data-ask-node="n"]');
  });
});

describe("findAnchor", () => {
  const dest = { node: "node-a", page: "jobs" as const, control: "jobs.pause" };
  const attrs = 'data-ask-page="jobs" data-ask-id="jobs.pause"';
  it("finds exactly one page-wide control", () => {
    const root = html(`<button ${attrs}></button>`);
    expect(findAnchor(root, dest)).toBe(root.firstElementChild);
  });
  it("prefers the per-node control and fails closed on ambiguity", () => {
    const root = html(`<button ${attrs} data-ask-node="node-a" id="own"></button><button ${attrs}></button>`);
    expect(findAnchor(root, dest)?.id).toBe("own");
    expect(findAnchor(html(`<i ${attrs}></i><i ${attrs}></i>`), dest)).toBeNull();
  });
  it("returns null when absent or hidden", () => {
    expect(findAnchor(html(""), dest)).toBeNull();
    expect(findAnchor(html(`<div hidden><button ${attrs}></button></div>`), dest)).toBeNull();
  });
  it("resolves rows by name, or to their list", () => {
    const rows = ["r1", "r2"].map(r => `<li><button ${attrs} data-ask-row="${r}"></button></li>`).join("");
    const root = html(`<ul>${rows}</ul>`);
    expect(findAnchor(root, { ...dest, row: "r2" })?.getAttribute("data-ask-row")).toBe("r2");
    expect(findAnchor(root, dest)?.tagName).toBe("UL");
    expect(findAnchor(root, { ...dest, row: "none" })).toBeNull();
  });
});

describe("anchorLabel", () => {
  it("prefers aria-label, then text, then the id", () => {
    expect(anchorLabel(html('<b aria-label="Named" data-ask-id="x">t</b>').firstElementChild as HTMLElement)).toBe("Named");
    expect(anchorLabel(html('<b data-ask-id="x"> Text </b>').firstElementChild as HTMLElement)).toBe("Text");
    expect(anchorLabel(html('<b data-ask-id="x"></b>').firstElementChild as HTMLElement)).toBe("x");
  });
});

describe("takeMeThere", () => {
  const make = (markup: string): { nav: AskNavigator; open: ReturnType<typeof vi.fn>; announce: ReturnType<typeof vi.fn> } => {
    const root = html(markup);
    const open = vi.fn(async () => undefined);
    const announce = vi.fn();
    return { nav: { open, root: () => root, announce }, open, announce };
  };
  it("opens the page only when no control is named", async () => {
    const { nav, open } = make("");
    expect(await takeMeThere(nav, { node: "n", page: "jobs" })).toBe(true);
    expect(open).toHaveBeenCalledWith("jobs", "n");
  });
  it("returns false when the control is missing", async () => {
    const { nav, announce } = make("");
    expect(await takeMeThere(nav, { node: "n", page: "jobs", control: "jobs.pause" })).toBe(false);
    expect(announce).not.toHaveBeenCalled();
  });
  it("opens folds, focuses, highlights, announces and clears the highlight", async () => {
    const { nav, announce } = make('<details><button data-ask-page="jobs" data-ask-id="jobs.pause">Pause</button></details>');
    const later = vi.fn();
    expect(await takeMeThere(nav, { node: "n", page: "jobs", control: "jobs.pause" }, later)).toBe(true);
    const button = document.querySelector("button")!;
    expect(document.querySelector("details")!.open).toBe(true);
    expect(document.activeElement).toBe(button);
    expect(button.classList.contains(HIGHLIGHT_CLASS)).toBe(true);
    expect(announce).toHaveBeenCalledWith("Pause");
    expect(later).toHaveBeenCalledWith(expect.any(Function), HIGHLIGHT_MS);
    later.mock.calls[0][0]();
    expect(button.classList.contains(HIGHLIGHT_CLASS)).toBe(false);
  });
  it("focuses the section itself when its first control is a destination of its own (r7 row 52)", async () => {
    // The invite section of the Accounts page: its first control is the Role select, with its own id.
    const { nav } = make('<section data-ask-page="accounts" data-ask-id="node.user.invite" aria-label="Create invite"><form>'
      + '<select data-ask-page="accounts" data-ask-id="node.user.invite.role"><option>user</option></select></form></section>');
    expect(await takeMeThere(nav, { node: "n", page: "accounts", control: "node.user.invite" }, vi.fn())).toBe(true);
    expect(document.activeElement?.closest("[data-ask-id]")?.getAttribute("data-ask-id")).toBe("node.user.invite");
    expect(document.querySelector("section")!.classList.contains(HIGHLIGHT_CLASS)).toBe(true);
  });
  it("still focuses a plain first control of a section that has no id of its own inside", async () => {
    const { nav } = make('<section data-ask-page="accounts" data-ask-id="node.user.invite"><input name="x"></section>');
    await takeMeThere(nav, { node: "n", page: "accounts", control: "node.user.invite" }, vi.fn());
    expect(document.activeElement).toBe(document.querySelector("input"));
  });
});
