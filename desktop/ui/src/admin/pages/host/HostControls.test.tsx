// @vitest-environment happy-dom
// The Host page's own buttons, pressed in the whole Admin shell with the shared copy code behind
// them. Stood in for: the node behind the transport and what the browser provides (its clipboard).
// Everything runs on the second node, so a control that acts on the primary instead shows.
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AdminShell } from "../../AdminShell";
import { adminLocation, navigateAdmin, readAdminRoute } from "../../navigation";
import { mockPrimary, type Result, type Request, type Session } from "../../transport";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "admin1", role: "admin", apiKey: false };
const NODE = "member";
const REMOVE = "sudo ragon-admin host root-helper remove --node second";
const INSTALL = "sudo ragon-admin host root-helper install --node second";
const swapLow = { id: "swap", title: "Swap space", name: "swap", state: "fail", explanation: "Swap is 16 GB.", fix: null };
const swapFixed = { ...swapLow, state: "ok", explanation: "Swap is 64 GB." };
const helper = { installed: true, works: true, verbs: ["swap"] };
const checked = (check: object, summary: string): Result =>
  ({ summary, fields: { node: NODE, ok: true, checks: [check], rootHelper: helper } });

let host: HTMLDivElement;
let root: Root;
let asked: Request[];
let answers: Record<string, () => Result | Promise<Result>>;
let clipboard: string[];
let refuses: boolean;
let jobsOf: (node: string) => { id: string }[];

const settle = () => act(async () => { for (let i = 0; i < 10; i += 1) await Promise.resolve(); });
const page = () => host.querySelector(".admin-host")!;
const buttons = (label: string) => [...page().querySelectorAll("button")].filter(item => item.textContent === label);
function button(label: string): HTMLButtonElement {
  expect(buttons(label), `button ${label}`).toHaveLength(1);
  return buttons(label)[0];
}
async function press(label: string): Promise<void> {
  expect(button(label).disabled).toBe(false);
  await act(async () => button(label).click());
  await settle();
}
const sent = (action: string) => asked.filter(request => request.action === action);
const said = () => [...page().querySelectorAll(":scope > [role=status]")].map(item => item.textContent);
const problems = () => [...page().querySelectorAll(".admin-host-problems [data-check-id]")].map(item => item.getAttribute("data-check-id"));
const passed = () => [...page().querySelectorAll(".admin-host-passed [data-check-id]")].map(item => item.getAttribute("data-check-id"));
const manual = () => page().querySelector(".admin-host-manual code")?.textContent ?? null;

beforeEach(async () => {
  localStorage.clear();
  sessionStorage.clear();
  asked = [];
  clipboard = [];
  refuses = false;
  answers = {
    "host.check": () => checked(swapLow, "1 check needs attention."),
    "host.root-helper.install": () => ({ summary: "install", fields: { manual: INSTALL } }),
    "host.root-helper.remove": () => ({ summary: "remove", fields: { manual: REMOVE } }),
  };
  vi.stubGlobal("navigator", { clipboard: { writeText: async (value: string) => {
    if (refuses) throw new Error("denied");
    clipboard.push(value);
  } } });
  const primary = mockPrimary();
  jobsOf = node => primary.jobs(node);
  const transport = { ...primary, preview: false, run: async (request: Request) => {
    asked.push(request);
    return (await answers[request.action]?.()) ?? primary.run(request);
  } };
  window.history.replaceState(null, "", "/");
  navigateAdmin({ area: "host", target: NODE });
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  await act(async () => root.render(h(AdminShell, { session, transport, modes: null })));
  await settle();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
});

describe("the Host page's buttons in the Admin shell", () => {
  it("checks the node again and shows the new result in place of the old one", async () => {
    expect(sent("host.check")).toHaveLength(1); // opening the page checks once
    expect(problems()).toEqual(["swap"]);
    expect(said()).toEqual(["1 check needs attention."]);

    let finish!: (reply: Result) => void;
    answers["host.check"] = () => new Promise<Result>(resolve => { finish = resolve; });
    await press("Check this node");
    expect(sent("host.check")).toHaveLength(2);
    expect(sent("host.check")[1]).toEqual({ primary: "primary", node: NODE, action: "host.check", inputs: {} });
    expect(button("Check this node").disabled).toBe(true); // no second check while one runs

    await act(async () => finish(checked(swapFixed, "Every check passed.")));
    await settle();
    expect(problems()).toEqual([]);
    expect(passed()).toEqual(["swap"]);
    expect(said()).toEqual(["Every check passed."]);
    expect(button("Check this node").disabled).toBe(false);
  });

  it("says so when the new check fails and lets the administrator try again", async () => {
    answers["host.check"] = () => Promise.reject(new Error("offline"));
    await press("Check this node");
    expect(said()).toEqual(["The action could not be completed."]);
    answers["host.check"] = () => checked(swapFixed, "Every check passed.");
    await press("Check this node");
    expect(said()).toEqual(["Every check passed."]);
  });

  it("shows the command the node gives for removing its root helper, and runs nothing else", async () => {
    expect(manual()).toBeNull();
    asked.length = 0;
    await press("Show remove command");
    expect(asked).toEqual([{ primary: "primary", node: NODE, action: "host.root-helper.remove", inputs: {} }]);
    expect(manual()).toBe(REMOVE);
  });

  it("copies the command that is shown, and drops Copied when another command replaces it", async () => {
    await press("Show remove command");
    expect(clipboard).toEqual([]);
    await press("Copy");
    expect(clipboard).toEqual([REMOVE]);
    expect(buttons("Copied")).toHaveLength(1);

    await press("Show install command");
    expect(manual()).toBe(INSTALL);
    expect(buttons("Copied")).toHaveLength(0);
    await press("Copy");
    expect(clipboard).toEqual([REMOVE, INSTALL]);
  });

  it("does not say Copied when the browser refuses", async () => {
    refuses = true;
    await press("Show remove command");
    await press("Copy");
    expect(clipboard).toEqual([]);
    expect(buttons("Copied")).toHaveLength(0);
    refuses = false;
    await press("Copy");
    expect(clipboard).toEqual([REMOVE]);
    expect(buttons("Copied")).toHaveLength(1);
  });

  it("opens the Jobs page of the same node, with the support bundle's job on it", async () => {
    await press("Make a support bundle");
    expect(sent("diag.bundle")).toEqual([{ primary: "primary", node: NODE, action: "diag.bundle", inputs: { node: NODE } }]);
    const [job] = jobsOf(NODE);
    await press("Open Jobs page");
    expect(readAdminRoute(adminLocation())).toEqual({ area: "jobs", target: NODE });
    expect(host.querySelector(".admin-host")).toBeNull();
    expect(host.querySelector('[data-admin-control="area-jobs"]')?.getAttribute("aria-current")).toBe("page");
    expect(host.querySelector(`tr[data-job-id="${job.id}"]`)?.textContent).toContain("diag.bundle");
  });
});
