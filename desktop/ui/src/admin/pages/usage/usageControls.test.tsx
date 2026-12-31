// @vitest-environment happy-dom
// The Usage page's own controls over the app's own transport: what is asked of the primary, and what is drawn of
// its answer. Only the primary's report is stood in for.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AdminPage } from "../../AdminShell";
import { connectAdmin } from "../../production";
import type { NodeInfo, Session } from "../../transport";
import { fakeNode, PRIMARY } from "../fakeNode.testkit";
import { UsagePage } from "./UsagePage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const row = (key: string, devices: number, sessions: number, tokens: number, keys: number) => ({ key, devices, sessions, tokens, keys });
const reports: Record<string, object[]> = {
  user: [row("ann", 2, 1, 1200, 0), row("bob", 1, 3, 34, 2)],
  group: [row("lab", 3, 4, 1234, 2)],
  day: [row("2026-12-20", 1, 1, 34, 1), row("2026-12-21", 2, 3, 1200, 1)],
};

let host: HTMLDivElement;
let root: Root;
let asked: Record<string, unknown>[];
let answers: boolean;
let transport: Awaited<ReturnType<typeof connectAdmin>>;
let saved: [string, string][];
let groupRows: object[];

const control = <E extends HTMLElement>(id: string) => host.querySelector<E>(`[data-admin-control="usage.${id}"]`)!;
async function change(id: string, value: string): Promise<void> {
  const input = control<HTMLInputElement | HTMLSelectElement>(id);
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")!.set!.call(input, value);
    input.dispatchEvent(new Event(input instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
}
async function group(label: string): Promise<void> {
  const option = [...control<HTMLSelectElement>("by").options].filter(item => item.textContent === label);
  expect(option, `grouping ${label}`).toHaveLength(1);
  await change("by", option[0].value);
}
const press = (id: string) => act(async () => control<HTMLButtonElement>(id).click());
const drawn = (part: "tbody" | "tfoot") => [...host.querySelectorAll(`${part} tr`)].map(line => [...line.children].map(cell => cell.textContent).join(" "));
const alerts = () => [...host.querySelectorAll("[role=alert]")].map(note => note.textContent);

beforeEach(async () => {
  asked = [];
  answers = true;
  saved = [];
  groupRows = reports.group;
  const fake = fakeNode({
    risks: { "node.user.usage": "read" },
    read(_, inputs) {
      asked.push(inputs);
      return answers ? { rows: inputs.by === "group" ? groupRows : reports[String(inputs.by)], since: null } : undefined;
    },
    act: () => { throw new Error("a report changes nothing"); },
  });
  transport = await connectAdmin(fake.send, true);
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  await act(async () => root.render(<UsagePage transport={transport} node={PRIMARY} today="2026-12-21"
    download={(name, csv) => saved.push([name, csv])} />));
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});

describe("the Usage page", () => {
  it("asks for the chosen grouping only when Show usage is pressed, and draws that report", async () => {
    await press("show");
    expect(asked).toEqual([{ from: "2026-12-21", to: "2026-12-21", by: "user" }]);
    expect(drawn("tbody")).toEqual(["ann 2 1 1,200 0", "bob 1 3 34 2"]);
    expect(drawn("tfoot")).toEqual(["Total 3 4 1,234 2"]);
    expect(host.querySelector("thead")!.textContent).toContain("Web sessions");
    expect(host.textContent).toContain("Web sessions are shown as the highest count observed each day.");
    expect(host.querySelector("h2")!.textContent).toBe("2026-12-21 through 2026-12-21 (UTC) · User");

    await group("Group");
    expect(asked).toHaveLength(1);
    expect(host.querySelector("h2")!.textContent).toContain("User"); // still the report on screen
    await press("show");
    expect(asked[1]).toEqual({ from: "2026-12-21", to: "2026-12-21", by: "group" });
    expect(drawn("tbody")).toEqual(["lab 3 4 1,234 2"]);
    expect(host.querySelector("h2")!.textContent).toContain("Group");

    await group("Day");
    await change("from", "2026-12-20");
    expect(host.querySelector("h2")!.textContent).toBe("2026-12-21 through 2026-12-21 (UTC) · Group");
    await press("show");
    expect(asked[2]).toEqual({ from: "2026-12-20", to: "2026-12-21", by: "day" });
    expect(drawn("tbody")).toEqual(["2026-12-20 1 1 34 1", "2026-12-21 2 3 1,200 1"]);
    expect(host.querySelector("h2")!.textContent).toBe("2026-12-20 through 2026-12-21 (UTC) · Day");
  });

  it("asks nothing for a period that ends before it starts, and says so", async () => {
    await change("to", "2026-12-19");
    expect(alerts()).toEqual(["Pick a start date that is not after the end date."]);
    expect(control<HTMLButtonElement>("show").disabled).toBe(true);
    await press("show");
    expect(asked).toEqual([]);
    await change("from", "2026-12-19");
    expect(alerts()).toEqual([]);
    await press("show");
    expect(asked).toEqual([{ from: "2026-12-19", to: "2026-12-19", by: "user" }]);
  });

  it("saves the report on screen, not the choice made after it", async () => {
    expect(control<HTMLButtonElement>("export").disabled).toBe(true);
    await group("Group");
    await press("show");
    await group("Day");
    await change("from", "2026-12-01");
    await press("export");
    expect(saved).toEqual([["usage-2026-12-21-2026-12-21-group.csv",
      "Group,Signed-in devices,Web sessions,Tokens,API keys\r\nlab,3,4,1234,2\r\n"]]);
  });

  it("labels ungrouped usage in the report and the CSV", async () => {
    groupRows = [row("", 0, 0, 14, 0), row("lab", 3, 4, 1234, 2)];
    await group("Group");
    await press("show");
    await group("Day");
    await press("export");

    expect.soft(drawn("tbody")).toEqual(["Ungrouped 0 0 14 0", "lab 3 4 1,234 2"]);
    expect(drawn("tfoot")).toEqual(["Total 3 4 1,248 2"]);
    expect.soft(saved).toEqual([["usage-2026-12-21-2026-12-21-group.csv",
      "Group,Signed-in devices,Web sessions,Tokens,API keys\r\nUngrouped,0,0,14,0\r\nlab,3,4,1234,2\r\n"]]);
  });

  it("labels the Python node's ungrouped key the same way", async () => {
    groupRows = [row("(ungrouped)", 0, 0, 14, 0)];
    await group("Group");
    await press("show");
    await press("export");

    expect.soft(drawn("tbody")).toEqual(["Ungrouped 0 0 14 0"]);
    expect(saved).toEqual([["usage-2026-12-21-2026-12-21-group.csv",
      "Group,Signed-in devices,Web sessions,Tokens,API keys\r\nUngrouped,0,0,14,0\r\n"]]);
  });

  it("hands the report to the browser as a file, on the page as the app draws it", async () => {
    // The browser's end of a download: a link to a blob that is still held when the link is pressed.
    const blobs = new Map<string, Blob>(), files: [string, Blob | undefined][] = [];
    vi.spyOn(URL, "createObjectURL").mockImplementation(blob => { blobs.set("blob:test/1", blob as Blob); return "blob:test/1"; });
    vi.spyOn(URL, "revokeObjectURL").mockImplementation(url => { blobs.delete(url); });
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) { files.push([this.download, blobs.get(this.href)]); });
    const node: NodeInfo = { id: PRIMARY, name: "Primary", state: "online" };
    const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false } as Session;
    await act(async () => root.render(<AdminPage area="usage" {...{ node, session, transport }} openJob={() => {}} />));
    await change("from", "2026-12-20");
    await change("to", "2026-12-21");
    await press("show");
    await press("export");
    expect(files.map(([name]) => name)).toEqual(["usage-2026-12-20-2026-12-21-user.csv"]);
    expect(await files[0][1]?.text()).toBe("User,Signed-in devices,Web sessions,Tokens,API keys\r\nann,2,1,1200,0\r\nbob,1,3,34,2\r\n");
  });

  it("takes the old report away when the next one fails", async () => {
    await press("show");
    answers = false;
    await group("Day");
    await press("show");
    expect(alerts()).toEqual(["The usage report could not be loaded."]);
    expect(host.querySelector("table")).toBeNull();
    expect(control<HTMLButtonElement>("export").disabled).toBe(true);
  });
});
