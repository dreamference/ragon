// @vitest-environment happy-dom
// The account gate in the whole window (tracker #3438): <App /> against a fake desktop bridge whose
// node requires sign-in. The window opens on the sign-in dialog, which cannot be put away; a wrong
// password keeps it; the right one lets the user in, and the node sees the sign-in the form made.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { ENGLISH, type AccountState } from "./account";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string; params: Record<string, unknown> };
type SignIn = { mode: string; username: string; password: string };

const SIGNED_OUT: AccountState = {
  lang: "en", text: ENGLISH, reachable: true, accounts: true, passwordLogin: true, setup: false, local: false,
  node: "box", primary: "box", signedIn: false, user: null, role: null, apiKey: false, error: null, replaced: null,
};

/** The main process: a node that has accounts and answers only the right password; and the app-server. */
function fakeNode() {
  const requests: Request[] = [];
  const signIns: SignIn[] = [];
  let state: AccountState = SIGNED_OUT;
  const answers: Record<string, unknown> = {
    "thread/list": { data: [], nextCursor: null },
    "permissionProfile/list": { data: [] },
    "model/list": { data: [] },
    "config/read": { config: {} },
    "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] },
    "fs/readDirectory": { entries: [] },
  };
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string; message?: unknown } & Partial<SignIn>) => {
      if (message.type === "account/state") return state;
      if (message.type === "account/signIn") {
        signIns.push({ mode: message.mode!, username: message.username!, password: message.password! });
        if (message.password !== "right") return { ok: false, code: -32001, message: "The password is wrong." };
        state = { ...SIGNED_OUT, signedIn: true, user: message.username!, role: "user" };
        return { ok: true, username: message.username, role: "user", mustChangePassword: false };
      }
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return { cwd: null };
      if (message.type === "work/send") {
        const request = message.message as Request;
        if (request.id === undefined || !request.method) return undefined;
        requests.push(request);
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
          data: { channel: "work://message", payload: { id: request.id, result: answers[request.method] ?? {} } },
        })));
        return undefined;
      }
      return null;
    },
  } as unknown as typeof window.electronBridge;
  return { requests, signIns };
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  localStorage.clear();
  window.location.hash = "";
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  vi.unstubAllGlobals();
});

/** Sets an input the way typing does, so React sees the change. */
function type(input: HTMLInputElement, text: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  setter.call(input, text);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

const gate = () => document.querySelector<HTMLElement>("section.account-gate[aria-modal='true']");

describe("App behind the account gate", () => {
  it("opens on a sign-in dialog that cannot be put away, and lets the user in only with the right password", async () => {
    const node = fakeNode();
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(gate()).not.toBeNull());
    expect(gate()!.querySelector("h2")?.textContent).toContain("box");
    // Nothing offers a way past it: no "Not now", and Escape does not close it.
    expect([...gate()!.querySelectorAll("button")].map((button) => button.textContent)).not.toContain(ENGLISH.NotNowAction);
    await act(async () => { gate()!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
    expect(gate()).not.toBeNull();
    // No chat was started and no message left for the agent while signed out.
    expect(node.requests.map((request) => request.method)).not.toContain("thread/start");
    expect(node.requests.map((request) => request.method)).not.toContain("turn/start");

    const submit = async (password: string) => {
      await act(async () => {
        type(gate()!.querySelector<HTMLInputElement>("#account-username")!, "ann");
        type(gate()!.querySelector<HTMLInputElement>("#account-password")!, password);
      });
      await act(async () => { gate()!.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
    };
    await submit("wrong");
    await vi.waitFor(() => expect(gate()!.querySelector("[role=alert]")?.textContent).toBeTruthy());
    expect(node.signIns).toEqual([{ mode: "signIn", username: "ann", password: "wrong" }]);
    expect(gate()).not.toBeNull();

    await submit("right");
    await vi.waitFor(() => expect(gate()).toBeNull());
    expect(node.signIns.at(-1)).toEqual({ mode: "signIn", username: "ann", password: "right" });
    // Signed in, the window shows the account: the avatar button, with the user's initial.
    await vi.waitFor(() => expect(document.querySelector(".avatar-button .avatar")?.textContent).toBe("A"));
  });
});
