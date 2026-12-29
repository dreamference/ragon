// @vitest-environment happy-dom
// Settings › Connections: one primary, and no way to switch to another but signing in there instead.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import type { AccountState } from "./account";
import * as bridge from "./bridge";
import { NodePage } from "./SettingsDialog";

const account: AccountState = {
  lang: "en", text: {}, reachable: true, accounts: true, setup: false, local: false, node: "office", primary: "office",
  signedIn: true, user: "ann", role: "user", apiKey: false, error: null, fingerprint: "BA78-16BF-8F01-CFEA-4141",
};
const node = (name: string, over: Partial<bridge.NodeEntry> = {}): bridge.NodeEntry =>
  ({ name, id: `id-${name}`, choice: name, inUse: false, model: null, contextTokens: null, state: "ready", version: "", coding: true, ...over });
let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => { act(() => root.unmount()); host.remove(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

async function show(nodes: bridge.NodeEntry[], over: Partial<bridge.NodeList> = {}, state: AccountState | null = account) {
  vi.spyOn(bridge.nodes, "list").mockResolvedValue({ thisMachine: "client", nodes, rememberedAway: null, hint: null, ...over });
  const onPrimary = vi.fn();
  await act(async () => root.render(<NodePage notice={() => {}} account={state} onPrimary={onPrimary} />));
  return onPrimary;
}
const actions = () => [...host.querySelectorAll("tr button")].map((button) => button.textContent);

it("names the one primary with its fingerprint and offers nothing for the nodes of its cluster", async () => {
  await show([node("office", { inUse: true }), node("attic")]);
  expect(host.querySelector(".node-primary")!.textContent).toBe("office · BA78-16BF-8F01-CFEA-4141");
  expect(actions()).toEqual([]);
});

it("greys out another cluster and leads to signing in there instead", async () => {
  const onPrimary = await show([node("office", { inUse: true }), node("lab", { otherCluster: true })]);
  const row = host.querySelector("tr.other-cluster")!;
  expect(row.textContent).toContain("another cluster");
  expect(actions()).toEqual(["Sign in there instead"]);
  await act(async () => row.querySelector("button")!.click());
  expect(onPrimary).toHaveBeenCalledExactlyOnceWith("lab", "there");
});

it("offers another cluster while the primary is away, and a sign-in when there is no primary yet", async () => {
  await show([node("lab", { otherCluster: true })], { rememberedAway: { name: "office", id: "id-office" } });
  expect(actions()).toEqual(["Sign in there instead"]);
  const onPrimary = await show([node("lab")], {}, { ...account, fingerprint: undefined, node: null, primary: null, signedIn: false, user: null });
  await act(async () => root.render(<NodePage key="again" notice={() => {}} account={null} onPrimary={onPrimary} />));
  expect(actions()).toEqual(["Sign in"]);
  await act(async () => host.querySelector<HTMLButtonElement>("tr button")!.click());
  expect(onPrimary).toHaveBeenCalledExactlyOnceWith("lab", "first");
});

it("offers no sign-in elsewhere on a node or a machine with one configured server", async () => {
  await show([node("lab", { otherCluster: true })], { thisMachine: "node" });
  expect(actions()).toEqual([]);
});
