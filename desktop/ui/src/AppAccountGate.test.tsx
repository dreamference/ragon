// @vitest-environment happy-dom
// The account gate in the whole window (tracker #3438): <App /> against a fake desktop bridge whose
// node requires sign-in. The window opens on the sign-in dialog, which cannot be put away; a wrong
// password keeps it; the right one lets the user in, and the node sees the sign-in the form made.
// While it is up the app's own keys do nothing (#4299): no message, terminal or settings behind it.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// A terminal's process starts at its pane's first fitted size (#5904), and nothing has a size here. This gives
// the pane one for the whole test, so that "no terminal behind the dialog" can fail too.
vi.mock("@xterm/addon-fit", () => ({
  FitAddon: class { activate() {} dispose() {} fit() {} proposeDimensions() { return { rows: 24, cols: 80 }; } },
}));

// The window takes its kind when it is imported, and only the desktop app's has the terminal panel.
vi.hoisted(() => { window.ragonWindowType = "electron"; });

import { AccountGate, type CompanyEnded } from "./AccountGate";
import { App } from "./App";
import { ENGLISH, type AccountState } from "./account";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Request = { id: number; method: string; params: Record<string, unknown> };
type SignIn = { mode: string; username: string; password: string };

const SIGNED_OUT: AccountState = {
  lang: "en", text: ENGLISH, reachable: true, accounts: true, passwordLogin: true, setup: false, local: false,
  node: "box", primary: "box", signedIn: false, user: null, role: null, apiKey: false, error: null, replaced: null,
};

const FOLDER = "/scratch/project";
const THREAD = {
  id: "thread-1", preview: "", cwd: FOLDER, createdAt: 1, updatedAt: 1, name: null, turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};

/** The main process: a node that has accounts and answers only the right password; and the app-server. */
function fakeNode() {
  const requests: Request[] = [];
  const signIns: SignIn[] = [];
  let state: AccountState = SIGNED_OUT;
  let quits = 0;
  const answers: Record<string, unknown> = {
    "thread/list": { data: [], nextCursor: null },
    "thread/start": { thread: THREAD },
    "turn/start": { turn: { id: "turn-1", items: [], status: "inProgress", error: null } },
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
        if (message.password === "too soon") {
          return { ok: false, code: -32006, message: "Sign-in not accepted. After a failed attempt it is paused for 240 s. Then check your username and password and try again." };
        }
        if (message.password !== "right") return { ok: false, code: -32001, message: "The password is wrong." };
        state = { ...SIGNED_OUT, signedIn: true, user: message.username!, role: "user" };
        return { ok: true, username: message.username, role: "user", mustChangePassword: false };
      }
      if (message.type === "app/quit") { quits += 1; return true; }
      if (message.type === "work/start") return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
      if (message.type === "work/target") return { cwd: FOLDER };
      if (message.type === "editors/list" || message.type === "terminal/list") return [];
      if (message.type === "env/list") return { found: [], problems: [] };
      if (message.type === "night/list") return { tasks: [], reports: [] };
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
  return { requests, signIns, quits: () => quits };
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  localStorage.clear();
  window.location.hash = "#work";
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(800);
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  window.location.hash = "";
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** Sets an input the way typing does, so React sees the change. */
function type(input: HTMLInputElement, text: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  setter.call(input, text);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

function typeMessage(textarea: HTMLTextAreaElement, text: string): void {
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(textarea, text);
  textarea.dispatchEvent(new Event("input", { bubbles: true }));
}

/** Presses a key where a keyboard delivers it: at the focused element, bubbling up to the window. */
async function press(key: string, mods: KeyboardEventInit = {}): Promise<void> {
  await act(async () => {
    const focused = document.activeElement;
    (focused?.isConnected ? focused : document.body).dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...mods }));
  });
}

/** A message from the keyboard: the key that puts the caret in the chat (Alt+L), then words and Enter where it went. */
async function askFromTheKeyboard(text: string): Promise<void> {
  await press("l", { altKey: true });
  const focused = document.activeElement;
  if (!(focused instanceof HTMLTextAreaElement)) return;
  await act(async () => typeMessage(focused, text));
  await press("Enter");
}

/** The same commands from the app's menu bar, which the main process sends the window. */
async function menu(command: string): Promise<void> {
  await act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "command", payload: command } })); });
}

const settings = () => document.querySelector(".settings-view");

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

    // The user tries to work all the same: a message, a terminal and the settings, by their keys and by the menu.
    const sentFor = (method: string) => node.requests.filter((request) => request.method === method).length;
    await askFromTheKeyboard("let me in");
    expect([sentFor("thread/start"), sentFor("turn/start")], "a message left the signed-out window").toEqual([0, 0]);
    expect(gate()!.contains(document.activeElement), "the focus left the dialog").toBe(true);
    await press("`", { ctrlKey: true });
    expect(sentFor("command/exec"), "a terminal started in the signed-out window").toBe(0);
    await press(",", { ctrlKey: true });
    expect(settings(), "the settings opened in the signed-out window").toBeNull();
    await menu("settings");
    expect(settings(), "the menu opened the settings in the signed-out window").toBeNull();
    // Leaving is still theirs: the key that quits the app does.
    await press("q", { ctrlKey: true });
    expect(node.quits()).toBe(1);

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
    const refusedWords = gate()!.querySelector("[role=alert]")!.textContent;

    // Paused: the window says for how long, by the server's own number, and not that the password was wrong (#1193).
    await submit("too soon");
    await vi.waitFor(() => expect(gate()!.querySelector("[role=alert]")?.textContent).toContain("4 min"));
    expect(gate()!.querySelector("[role=alert]")!.textContent).not.toContain(refusedWords);

    await submit("right");
    await vi.waitFor(() => expect(gate()).toBeNull());
    expect(node.signIns.at(-1)).toEqual({ mode: "signIn", username: "ann", password: "right" });
    // Signed in, the window shows the account: the avatar button, with the user's initial.
    await vi.waitFor(() => expect(document.querySelector(".avatar-button .avatar")?.textContent).toBe("A"));

    // And the same three keys now work.
    await press(",", { ctrlKey: true });
    await vi.waitFor(() => expect(settings()).not.toBeNull());
    await menu("settings");
    await vi.waitFor(() => expect(settings()).toBeNull());
    await press("`", { ctrlKey: true });
    await vi.waitFor(() => expect(sentFor("command/exec")).toBe(1));
    await askFromTheKeyboard("hello");
    await vi.waitFor(() => expect([sentFor("thread/start"), sentFor("turn/start")]).toEqual([1, 1]));
  });
});

it("dismisses a code whose matching refusal arrived before the start reply", async () => {
  let reply!: (value: { ok: true; loginId: string; userCode: string; timeoutMs: number }) => void;
  const company = {
    start: () => new Promise<Parameters<typeof reply>[0]>((resolve) => { reply = resolve; }),
    cancel: vi.fn(),
  };
  const render = (companyEnded: CompanyEnded | null) => root.render(
    <AccountGate state={{ ...SIGNED_OUT, company: true }} view={{ kind: "signIn" }} company={company}
      companyEnded={companyEnded} submit={vi.fn()} onSignedIn={vi.fn()} onRetry={vi.fn()} onDismiss={vi.fn()} />,
  );
  await act(async () => render(null));
  const button = [...host.querySelectorAll("button")].find((item) => item.textContent === ENGLISH.CompanySignIn)!;
  await act(async () => button.click());
  await act(async () => render({ loginId: "pending", seq: 1, success: false }));
  await act(async () => reply({ ok: true, loginId: "pending", userCode: "STALE-CODE", timeoutMs: 60_000 }));
  expect(host.textContent).toContain(ENGLISH.CompanyDenied);
  expect(host.textContent).not.toContain("STALE-CODE");
});
