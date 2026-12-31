// @vitest-environment happy-dom
// The one primary in the whole window: <App /> against a fake bridge. A first primary, one whose
// identity changed and one that does not answer each lead to the question about it, and only a yes
// sends anything, naming the primary and the fingerprint the question showed.
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ENGLISH, say, type AccountState } from "./account";
import { shortFingerprint, type PrimaryLook } from "./primary";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const ALPHA = "a1".repeat(32);
const BETA = "b2".repeat(32);
const SIGNED_OUT: AccountState = {
  lang: "en", text: ENGLISH, reachable: true, accounts: true, passwordLogin: true, setup: false, local: false,
  node: "alpha", primary: "alpha", signedIn: false, user: null, role: null, apiKey: false, error: null, replaced: null,
};
const SIGNED_IN: AccountState = { ...SIGNED_OUT, signedIn: true, user: "ann", role: "user", fingerprint: ALPHA };
const LOOK: PrimaryLook = { name: "alpha", id: "id-alpha", certificate: ALPHA, accounts: true, passwordLogin: true, setup: false, current: null, error: null };
const node = (name: string, more: object) => ({
  name, id: `id-${name}`, choice: name, inUse: false, otherCluster: false, model: "m", contextTokens: 1000, state: "ready", version: "0.9.12", coding: true, takesNodes: true, ...more,
});

const WAITS = "Waiting for the primary (alpha), which does not answer; Ragon goes on by itself when it is back.";

/** The host of the window, whose app-server waits while the primary is away: `state` is the account it reads, `looks` what a primary says it is. */
function fakeHost(kind: "electron" | "ide", state: AccountState, looks: Record<string, PrimaryLook>, unlinked: string[] = []) {
  const sent: Record<string, unknown>[] = [];
  const told = { starts: 0, hold: null as Promise<void> | null, fail: false };
  let current = state;
  window.ragonWindowType = kind;
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; choice?: string; password?: string; message?: { id?: number; method?: string } }) => {
      if (message.type.startsWith("account/") && message.type !== "account/state") sent.push(message);
      switch (message.type) {
        case "account/state": {
          if (told.hold) await told.hold;
          if (told.fail) throw new Error("ragon did not answer");
          return current;
        }
        case "account/lookPrimary": return looks[message.choice!] ?? { ...LOOK, error: `nothing answers at ${message.choice}` };
        case "account/usePrimary":
          current = { ...SIGNED_OUT, fingerprint: looks[message.choice!].certificate! };
          return { ok: true, username: null, role: null, unlinked };
        case "account/signInAt":
        case "account/replacePasswordAt":
          if (message.type === "account/signInAt" && message.password === "one-time") return { ok: false, code: -32005, message: "a new password is needed" };
          current = { ...SIGNED_IN, node: "beta", primary: "beta", fingerprint: BETA };
          return { ok: true, username: "ann", role: "user", unlinked };
        case "node/list": return { thisMachine: "client", rememberedAway: null, hint: null, nodes: [node("alpha", { inUse: true }), node("beta", { otherCluster: true })] };
        case "work/start":
          told.starts += 1;
          if (!current.reachable && current.signedIn) {
            window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://stderr", payload: `⏳ ${WAITS}` } }));
            return new Promise(() => {});
          }
          return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
        case "work/target": return { cwd: "/scratch/project" };
        case "editors/list": case "terminal/list": return [];
        case "env/list": return { found: [], problems: [] };
        case "night/list": return { tasks: [], reports: [] };
        case "work/send": {
          const { id, method } = message.message ?? {};
          if (id === undefined || !method) return undefined;
          const result = method === "config/read" ? { config: {} } : method === "configRequirements/read" ? { requirements: null }
            : method === "fs/readDirectory" ? { entries: [] } : { data: [], nextCursor: null };
          queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id, result } } })));
          return undefined;
        }
        default: return null;
      }
    },
  } as unknown as typeof window.electronBridge;
  return { sent, told, account: () => current, signIn: (next: AccountState) => { current = next; } };
}

// Each test loads the whole window again, which takes seconds on a busy machine.
vi.setConfig({ testTimeout: 60_000 });
const until = (check: () => unknown) => vi.waitFor(check, { timeout: 10_000 });

let host: HTMLDivElement;
let root: Root | undefined;
let act: typeof import("react").act;

/** Draws the window; the page reads which host it is in once, as it loads. */
async function open(): Promise<void> {
  vi.resetModules();
  const React = await import("react");
  act = React.act;
  const { createRoot } = await import("react-dom/client");
  const { App } = await import("./App");
  const drawn = root = createRoot(host);
  await act(async () => drawn.render(React.createElement(App)));
}

beforeEach(() => {
  localStorage.clear();
  window.location.hash = "#work";
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  host = document.createElement("div");
  document.body.appendChild(host);
});

afterEach(() => {
  act(() => root?.unmount());
  root = undefined;
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  window.location.hash = "";
  vi.unstubAllGlobals();
});

const dialog = () => document.querySelector<HTMLElement>("section.account-gate[aria-modal='true']");
const title = () => dialog()?.querySelector("h2")?.textContent;
const buttons = () => [...(dialog()?.querySelectorAll("button") ?? [])];
const press = async (label: string) => {
  await until(() => expect(buttons().map((button) => button.textContent)).toContain(label));
  await act(async () => buttons().find((button) => button.textContent === label)!.click());
};
const type = (id: string, text: string) => {
  const input = dialog()!.querySelector<HTMLInputElement>(id)!;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, text);
  input.dispatchEvent(new Event("input", { bubbles: true }));
};

describe("App and its one primary", () => {
  it("asks about a first primary by name and fingerprint, and signs in only after the yes", async () => {
    const window_ = fakeHost("electron", { ...SIGNED_OUT, firstTrust: { name: "alpha", id: "id-alpha", certificate: ALPHA } }, { "id-alpha": LOOK });
    await open();
    await until(() => expect(dialog()?.textContent).toContain(shortFingerprint(ALPHA)));
    expect(title()).toBe(say(ENGLISH, "FirstTrustTitle", "alpha"));
    expect(dialog()!.querySelector("input"), "a password was asked for before the yes").toBeNull();
    expect(window_.sent.map((message) => message.type)).toEqual(["account/lookPrimary"]);
    await press(ENGLISH.ContinueAction);
    await until(() => expect(dialog()?.querySelector("#account-password")).not.toBeNull());
    expect(window_.sent.at(-1)).toEqual({ type: "account/usePrimary", choice: "id-alpha", certificate: ALPHA, replace: "no" });
  });

  it("says that the identity changed and shows the new fingerprint", async () => {
    fakeHost("electron", { ...SIGNED_IN, signedIn: false, replaced: { name: "Alpha Cluster", id: "id-alpha", certificate: BETA } }, { "id-alpha": { ...LOOK, certificate: BETA, current: { name: "alpha", id: "id-alpha" } } });
    await open();
    await until(() => expect(dialog()?.textContent).toContain(shortFingerprint(BETA)));
    expect(title()).toBe(say(ENGLISH, "IdentityChangedTitle", "alpha"));
    expect(buttons().map((button) => button.textContent)).toContain(ENGLISH.SignInAgainAction);
  });

  it.each(["electron", "ide"] as const)("offers another primary in %s while the own one is away, and replaces the sign-in only with the form", async (kind) => {
    const window_ = fakeHost(kind, { ...SIGNED_IN, reachable: false, error: "alpha does not answer" },
      { beta: { ...LOOK, name: "beta", id: "id-beta", certificate: BETA, current: { name: "alpha", id: "id-alpha" } } }, ["Telegram bridge"]);
    await open();
    await until(() => expect(document.querySelector(".startup")?.textContent).toContain(WAITS));
    await act(async () => [...document.querySelectorAll<HTMLButtonElement>(".startup button")].find((button) => button.textContent === ENGLISH.SignInElsewhereAction)!.click());
    await press("Find nodes on this network");
    await until(() => expect(dialog()!.querySelector(".other-cluster")?.textContent).toContain("beta"));
    expect(dialog()!.querySelector(".other-cluster")!.textContent).toContain("Sign in there instead");
    expect(buttons().some((button) => button.textContent!.includes("alpha")), "the primary that is away was offered").toBe(false);
    await act(async () => dialog()!.querySelector<HTMLButtonElement>(".other-cluster")!.click());
    await until(() => expect(dialog()?.textContent).toContain(shortFingerprint(BETA)));
    expect(dialog()!.textContent).toContain(say(ENGLISH, "ReplacesSignIn", "alpha"));
    await press(ENGLISH.SignInAction);
    await act(async () => { type("#account-username", "ann"); type("#account-password", "right"); });
    expect(window_.sent.map((message) => message.type), "something was sent before the form").toEqual(["account/lookPrimary"]);
    await act(async () => { dialog()!.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
    await until(() => expect(dialog()?.textContent).toContain("Telegram bridge"));
    expect(window_.sent.at(-1)).toMatchObject({ type: "account/signInAt", choice: "beta", certificate: BETA, replace: "id-alpha", username: "ann", password: "right" });
    expect(window_.account().primary).toBe("beta");
    await press(ENGLISH.ContinueAction);
    await until(() => expect(dialog()).toBeNull());
  });

  it.fails("offers first-account creation on the selected local primary (bug #5422)", async () => {
    const localPrimary = {
      ...LOOK, name: "beta", id: "id-beta", certificate: BETA, setup: true, local: true,
      current: { name: "alpha", id: "id-alpha" },
    };
    const window_ = fakeHost("electron", SIGNED_IN, { beta: localPrimary });
    await open();
    await until(() => expect(host.querySelector(".avatar-button")).not.toBeNull());
    await act(async () => host.querySelector<HTMLButtonElement>(".avatar-button")!.click());
    await act(async () => host.querySelector<HTMLButtonElement>('.avatar-anchor [role="menuitem"]')!.click());
    const connections = [...host.querySelectorAll<HTMLButtonElement>(".settings-nav button")]
      .find((button) => button.textContent === "Connections");
    expect(connections).toBeDefined();
    await act(async () => connections!.click());
    await until(() => expect(host.querySelector<HTMLButtonElement>("table.nodes tr.other-cluster button")?.disabled).toBe(false));
    await act(async () => host.querySelector<HTMLButtonElement>("table.nodes tr.other-cluster button")!.click());
    await until(() => expect(dialog()?.textContent).toContain(shortFingerprint(BETA)));
    expect(dialog()?.textContent).not.toContain(say(ENGLISH, "FirstAccountElsewhere", "beta"));
    const action = buttons().find((button) => button.textContent !== ENGLISH.NotNowAction);
    expect(action).toBeDefined();
    await act(async () => action!.click());
    expect(title()).toBe(say(ENGLISH, "CreateFirstTitle", "beta"));
    expect(window_.sent.map((message) => message.type)).toEqual(["account/lookPrimary"]);
  });

  it("replaces a one-time password at the primary that was asked about", async () => {
    const window_ = fakeHost("electron", { ...SIGNED_IN, signedIn: false, replaced: { name: "alpha", id: "id-alpha", certificate: BETA } }, { "id-alpha": { ...LOOK, certificate: BETA, current: { name: "alpha", id: "id-alpha" } } });
    await open();
    await press(ENGLISH.SignInAgainAction);
    const submit = () => act(async () => { dialog()!.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
    await act(async () => { type("#account-username", "ann"); type("#account-password", "one-time"); });
    await submit();
    await until(() => expect(dialog()?.querySelector("#account-confirm")).not.toBeNull());
    await act(async () => { type("#account-password", "fixture-next"); type("#account-confirm", "fixture-next"); });
    await submit();
    await until(() => expect(window_.sent.at(-1)).toEqual({ type: "account/replacePasswordAt", choice: "id-alpha", certificate: BETA, replace: "id-alpha", username: "ann", password: "one-time", newPassword: "fixture-next" }));
  });

  it("asks for the sign-in once the account can be read again after an answered question", async () => {
    const window_ = fakeHost("electron", { ...SIGNED_OUT, firstTrust: { name: "alpha", id: "id-alpha", certificate: ALPHA } }, { "id-alpha": LOOK });
    await open();
    await until(() => expect(dialog()?.textContent).toContain(shortFingerprint(ALPHA)));
    window_.told.fail = true;
    await press(ENGLISH.ContinueAction);
    await until(() => expect(dialog()).toBeNull());
    window_.told.fail = false;
    await until(() => expect(dialog()?.querySelector("#account-password")).not.toBeNull());
    expect(window_.sent.map((message) => message.type)).toEqual(["account/lookPrimary", "account/usePrimary"]);
  });

  it.each(["firstTrust", "replaced"] as const)("goes from an answered %s question straight to what stopped, while the account is read again", async (asks) => {
    const window_ = fakeHost("electron", { ...SIGNED_OUT, [asks]: { name: "alpha", id: "id-alpha", certificate: ALPHA } }, { "id-alpha": { ...LOOK, accounts: false } }, ["Telegram bridge"]);
    await open();
    await until(() => expect(dialog()?.textContent).toContain(shortFingerprint(ALPHA)));
    let release = () => {};
    window_.told.hold = new Promise((resolve) => { release = resolve; });
    await press(asks === "replaced" ? ENGLISH.SignInAgainAction : ENGLISH.ContinueAction);
    await until(() => expect(dialog()?.textContent).toContain("Telegram bridge"));
    expect(window_.sent.map((message) => message.type)).toEqual(["account/lookPrimary", "account/usePrimary"]);
    await press(ENGLISH.ContinueAction);
    expect(dialog(), "the answered question came back").toBeNull();
    await act(async () => release());
    await until(() => expect(dialog()?.querySelector("#account-password")).not.toBeNull());
  });

  it.each(["electron", "ide"] as const)("starts its server again in %s and shows who is in after a sign-in made elsewhere", async (kind) => {
    const window_ = fakeHost(kind, SIGNED_IN, {});
    await open();
    await until(() => expect(window_.told.starts).toBeGreaterThan(0));
    await until(() => expect(document.querySelector(".startup")).toBeNull());
    const before = window_.told.starts;
    window_.signIn({ ...SIGNED_OUT, fingerprint: BETA });
    await act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://restart", payload: null } })); });
    await until(() => expect(window_.told.starts).toBeGreaterThan(before));
    await until(() => expect(dialog()?.querySelector("#account-password")).not.toBeNull());
  });

  it("sends nothing and comes back to the note when no other primary is chosen", async () => {
    const window_ = fakeHost("electron", { ...SIGNED_OUT, reachable: false, error: "alpha does not answer" }, {});
    await open();
    await press(ENGLISH.SignInElsewhereAction);
    await press(ENGLISH.NotNowAction);
    await until(() => expect(buttons().map((button) => button.textContent)).toContain(ENGLISH.SignInElsewhereAction));
    expect(window_.sent).toEqual([]);
  });
});
