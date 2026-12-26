// @vitest-environment happy-dom
// The whole window, not the box alone: the launcher's active account can change between two of the
// window's account reads. Admin's password box then names the account and node main answered for,
// while the window's own account view is still the one before, and sends its password for just that.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import type { AccountState } from "./account";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const signedIn = (user: string, primary: string): AccountState => ({
  reachable: true, accounts: true, local: false, signedIn: true, user, role: "admin", node: primary, primary, apiKey: false, text: {},
} as unknown as AccountState);

let root: Root;
let host: HTMLElement;
let view: AccountState;
let asked: { wants: "password"; binding: string; account: string; node: string };
const sent: Record<string, unknown>[] = [];
const types: string[] = [];

const main = async (message: Record<string, unknown>): Promise<unknown> => {
  const type = String(message.type);
  types.push(type);
  if (type === "account/state") return view;
  if (type === "account/adminState") return asked;
  if (type === "account/adminSignIn") {
    sent.push(message);
    return { ok: false, reason: "unreachable" };
  }
  // No Admin grant, and no agent server behind this window.
  if (type.startsWith("admin/")) throw new Error("no grant");
  return new Promise(() => undefined);
};
const names = () => ["account", "node"].map(field => host.querySelector(`form [data-admin-field="${field}"]`)?.textContent);

// The app reads which window it is in as it loads, so that is set first. The load itself takes
// seconds on a busy machine: not on a test's time.
beforeAll(async () => {
  window.ragonWindowType = "electron";
  window.electronBridge = { sendMessageFromView: message => main(message as Record<string, unknown>) };
  await import("./App");
}, 60_000);
beforeEach(() => {
  sent.length = 0;
  types.length = 0;
  window.history.replaceState(null, "", "?admin=dashboard");
  host = document.body.appendChild(document.createElement("div"));
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.useRealTimers();
});

it("names the account main asks about, not the older one the window still shows", async () => {
  const { App } = await import("./App");
  view = signedIn("ada", "box");
  asked = { wants: "password", binding: "for-bob", account: "bob", node: "studio" };
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(host.querySelector('[data-admin-control="admin-password"]')).not.toBeNull());
  expect(names()).toEqual(["bob", "studio"]);

  await act(async () => {
    const box = host.querySelector<HTMLInputElement>('[data-admin-control="admin-password"]')!;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(box, "fixture-password");
    box.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => { host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
  expect(sent).toEqual([{ type: "account/adminSignIn", password: "fixture-password", binding: "for-bob" }]);
});

it("asks anew, and empty, when the next account read finds another sign-in active under the same name", async () => {
  const { App } = await import("./App");
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  view = signedIn("ada", "box");
  asked = { wants: "password", binding: "first", account: "ada", node: "box" };
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(names()).toEqual(["ada", "box"]));
  const first = host.querySelector<HTMLInputElement>('[data-admin-control="admin-password"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(first, "typed for box");
    first.dispatchEvent(new Event("input", { bubbles: true }));
  });
  asked = { wants: "password", binding: "second", account: "ada", node: "studio" };
  view = signedIn("ada", "studio");
  await act(async () => { vi.advanceTimersByTime(30_000); });
  await vi.waitFor(() => expect(names()).toEqual(["ada", "studio"]));
  expect(host.querySelector<HTMLInputElement>('[data-admin-control="admin-password"]')!.value).toBe("");
  expect(sent).toEqual([]);
});

// A node without accounts, its own app: Admin is opened in the browser on the node (#845).
it("says where Admin of a node without accounts is opened, and asks the primary nothing", async () => {
  const { App } = await import("./App");
  view = { reachable: true, accounts: false, local: true, signedIn: false, user: null, role: null, node: "box", primary: "box", apiKey: false, text: {} } as unknown as AccountState;
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(host.querySelector('[data-admin-state="browser-only"]')?.textContent)
    .toBe("Admin of this node is opened in the browser on the node itself."));
  expect(host.textContent).not.toContain("Primary unreachable");
  // Every Admin message goes through main, so none sent means the primary was not asked.
  expect(types.filter(type => type.startsWith("admin/") || type === "account/adminState")).toEqual([]);
});
