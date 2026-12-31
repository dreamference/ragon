// @vitest-environment happy-dom
// The account gate inside the VS Code panel host (`ragonWindowType = "ide"`, tracker #6071):
// <App /> against the IDE host inventory and the server's one-time password challenge.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { ENGLISH, PASSWORD_CHANGE_REQUIRED, type AccountState } from "./account";
import inventory from "./host-inventory.json";

vi.hoisted(() => {
  window.ragonWindowType = "ide";
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type HostMessage = {
  type: string;
  mode?: string;
  username?: string;
  password?: string;
  newPassword?: string;
  message?: { id?: number; method?: string };
};

const SIGNED_OUT: AccountState = {
  lang: "en",
  text: ENGLISH,
  reachable: true,
  accounts: true,
  passwordLogin: true,
  setup: false,
  local: true,
  node: "box",
  primary: "box",
  signedIn: false,
  user: null,
  role: null,
  apiKey: false,
  error: null,
  replaced: null,
};

function installIdeHost() {
  let state: AccountState = SIGNED_OUT;
  const replaced: { username: string; password: string; newPassword: string }[] = [];
  const ideMessages = inventory.messages as Record<string, { ide: string }>;

  window.ragonWindowType = "ide";
  window.electronBridge = {
    sendMessageFromView: async (message: HostMessage) => {
      if (ideMessages[message.type]?.ide === "none") {
        throw new Error(`The Ragon panel cannot send ${message.type}.`);
      }
      if (message.type === "account/state") return state;
      if (message.type === "account/signIn") {
        if (message.password === "one-time") {
          return { ok: false, code: PASSWORD_CHANGE_REQUIRED, message: "Choose a new password to sign in." };
        }
        if (message.password !== "right") {
          return { ok: false, code: -32001, message: "Wrong username or password." };
        }
        state = { ...SIGNED_OUT, signedIn: true, user: message.username ?? "ann", role: "user" };
        return { ok: true, username: state.user, role: "user", mustChangePassword: false };
      }
      if (message.type === "account/replacePassword") {
        if (message.password !== "one-time") {
          return { ok: false, code: -32001, message: "Wrong username or password." };
        }
        replaced.push({
          username: message.username ?? "",
          password: message.password ?? "",
          newPassword: message.newPassword ?? "",
        });
        state = { ...SIGNED_OUT, signedIn: true, user: message.username ?? "ann", role: "user" };
        return { ok: true, username: state.user, role: "user", mustChangePassword: false };
      }
      if (message.type === "work/start") return { served_model: "test-model", started: true };
      if (message.type === "work/target") return { cwd: "/work/project", thread: null };
      if (message.type === "work/airgapped") return { level: "off", source: "the test" };
      if (message.type === "prefs/read") return {};
      if (message.type === "work/send" && message.message?.method && message.message.id !== undefined) {
        const list = /\/(?:list|readDirectory)$/.test(message.message.method);
        queueMicrotask(() =>
          window.dispatchEvent(
            new MessageEvent("message", {
              data: {
                channel: "work://message",
                payload: {
                  id: message.message!.id,
                  result: list ? { data: [], entries: [], nextCursor: null } : { config: {}, requirements: null },
                },
              },
            }),
          ));
      }
      return null;
    },
  } as unknown as typeof window.electronBridge;

  return { replaced };
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  localStorage.clear();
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

function setInput(input: HTMLInputElement, value: string): void {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

const gate = () => document.querySelector<HTMLElement>("section.account-gate[aria-modal='true']");

describe("Account gate in the editor panel", () => {
  it("signs in through the editor panel when no password change is required", async () => {
    installIdeHost();
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(gate()).not.toBeNull());

    await act(async () => {
      setInput(gate()!.querySelector<HTMLInputElement>("#account-username")!, "ann");
      setInput(gate()!.querySelector<HTMLInputElement>("#account-password")!, "right");
    });
    await act(async () => {
      gate()!.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });

    await vi.waitFor(() => expect(gate()).toBeNull());
    await vi.waitFor(() => expect(host.querySelector<HTMLTextAreaElement>(".composer textarea")?.disabled).toBe(false));
  });

  it.fails("a one-time password in the editor panel offers the new-password step or terminal guidance (bug #6071)", async () => {
    const ide = installIdeHost();
    await act(async () => root.render(<App />));
    await vi.waitFor(() => expect(gate()).not.toBeNull());

    await act(async () => {
      setInput(gate()!.querySelector<HTMLInputElement>("#account-username")!, "ann");
      setInput(gate()!.querySelector<HTMLInputElement>("#account-password")!, "one-time");
    });
    await act(async () => {
      gate()!.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });

    await vi.waitFor(() => {
      expect(gate()?.getAttribute("aria-busy")).toBeNull();
      expect(
        Boolean(gate()?.querySelector("#account-confirm") || gate()?.querySelector("[role='alert']")),
      ).toBe(true);
    });

    const confirmField = gate()?.querySelector<HTMLInputElement>("#account-confirm");
    if (confirmField) {
      await act(async () => {
        setInput(gate()!.querySelector<HTMLInputElement>("#account-password")!, "fixture-next");
        setInput(confirmField, "fixture-next");
      });
      await act(async () => {
        gate()!.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      });
      await vi.waitFor(() => expect(gate()).toBeNull());
      expect(ide.replaced).toEqual([{ username: "ann", password: "one-time", newPassword: "fixture-next" }]);
    } else {
      const alertText = gate()?.querySelector("[role='alert']")?.textContent?.trim() ?? "";
      expect(alertText).not.toBe("Choose a new password to sign in.");
      expect(alertText).toMatch(/\bragon\b/);
    }
  });
});
