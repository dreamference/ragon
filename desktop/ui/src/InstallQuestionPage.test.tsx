// @vitest-environment happy-dom
// The installer's question at the app's first start (FRONTDOOR R2, OP25): in the real App before the
// welcome page, and its states on their own.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import contract from "../../../contracts/install-question.json";
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import type { InstallKind, InstallQuestion, NodeEntry, NodeList } from "./bridge";
import { InstallQuestionPage } from "./InstallQuestionPage";
import { INSTALL_WORDS as WORDS } from "./installWords";
import workspaceStyles from "./styles.css?raw";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const COMMAND = "ragon-admin node add 33333333-cccc --user someone";
const QUESTION = { ask: true, self: "33333333-cccc", command: COMMAND };
const entry = (name: string, id: string): NodeEntry =>
  ({ name, id, choice: name, inUse: false, model: null, contextTokens: null, state: "ready", version: "0.9.12", coding: true, takesNodes: true });
const listOf = (...nodes: NodeEntry[]): NodeList => ({ thisMachine: "node", nodes, rememberedAway: null, hint: null });
const SELF = entry("desk-mac", "33333333-cccc");
const OFFICE = entry("office", "11111111-aaaa");

let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
});

const button = (label: string) => [...host.querySelectorAll("button")].find((each) => each.textContent?.startsWith(label));
const click = (label: string) => act(async () => button(label)!.click());

it("uses the words of every installer", () => {
  expect(contract).toMatchObject(WORDS);
});

describe("the page", () => {
  const save = vi.fn(async (_kind: InstallKind) => undefined);
  const done = vi.fn();
  const join = vi.fn();
  const show = async (list: () => Promise<NodeList>, question: InstallQuestion = QUESTION) => {
    save.mockClear();
    done.mockClear();
    join.mockClear();
    await act(async () => root.render(<InstallQuestionPage question={question} list={list} save={save} onDone={done} onJoin={join} />));
  };

  it("asks the one question with two answers, and says these machines cannot have others yet", async () => {
    const list = vi.fn(async () => listOf());
    await show(list);
    expect(host.textContent).toContain(WORDS.question);
    expect(host.querySelectorAll("button")).toHaveLength(2);
    expect(host.textContent).toContain(WORDS.alone_note);
    // No browse before somebody asks for one: the egress audit counts it.
    expect(list).not.toHaveBeenCalled();
    await click(WORDS.first);
    expect(save.mock.calls).toEqual([["first"]]);
    expect(done).toHaveBeenCalledOnce();
  });

  it("lists the primaries without this machine, and names the command to run on the chosen one", async () => {
    await show(async () => listOf(SELF, OFFICE));
    await click(WORDS.join);
    expect([...host.querySelectorAll('[role="radio"]')].map((each) => each.textContent)).toEqual(["office"]);
    expect(host.textContent).not.toContain(COMMAND);
    await click("office");
    expect(host.textContent).toContain("run this on office");
    expect(host.querySelector("pre")?.textContent).toBe(COMMAND);
    expect(host.textContent).not.toMatch(/paired/i);
  });

  it("names the way to a node id instead of a command that would fail without one (#1455)", async () => {
    await show(async () => listOf(OFFICE), { ask: true, self: null, command: null });
    await click(WORDS.join);
    await click("office");
    expect(host.querySelector('[role="alert"]')?.textContent).toContain("Run the installer again without --no-advertise");
    expect(host.querySelector("pre")).toBeNull();
    await act(async () => root.render(null));
    // Nobody to join: it can be the first machine all the same.
    await show(async () => listOf(), { ask: true, self: null, command: null });
    await click(WORDS.join);
    await click(WORDS.first);
    expect(save.mock.calls).toEqual([["first"]]);
  });

  it("tells who may not read the node id how an administrator does, and not to install again (#1494)", async () => {
    const readId = "Get-Content -LiteralPath 'C:\\ProgramData\\Ragon\\node-id'";
    const command = "ragon-admin node add <node id> --user RagonJob";
    await show(async () => listOf(OFFICE), { ask: true, self: null, command, readId });
    await click(WORDS.join);
    expect(host.querySelector("pre")).toBeNull();
    await click("office");
    expect([...host.querySelectorAll("pre")].map((each) => each.textContent)).toEqual([readId, command]);
    expect(host.textContent).toContain("only an administrator may read it");
    expect(host.textContent).toContain("run this on office");
    expect(host.textContent).not.toMatch(/installer|--no-advertise/);
  });

  it("keeps no answer when a primary was only chosen: nothing is paired yet (#1410)", async () => {
    await show(async () => listOf(OFFICE));
    await click(WORDS.join);
    await click("office");
    await click("Continue");
    expect(save).not.toHaveBeenCalled();
    expect(done).not.toHaveBeenCalled();
    expect(join).toHaveBeenCalledOnce();
  });

  it("offers only machines that can take a node in (#1413)", async () => {
    const alone = { ...entry("other-mac", "22222222-bbbb"), takesNodes: false };
    await show(async () => listOf(alone, OFFICE, { ...entry("", "44444444-dddd") }, { ...entry("nameless", ""), choice: null }));
    await click(WORDS.join);
    expect([...host.querySelectorAll('[role="radio"]')].map((each) => each.textContent)).toEqual(["office", "44444444-dddd"]);
    act(() => root.unmount());
    root = createRoot(host);
    await show(async () => listOf(alone));
    await click(WORDS.join);
    expect(host.textContent).toContain(WORDS.none_found);
    expect(host.querySelectorAll('[role="radio"]')).toHaveLength(0);
  });

  it("offers to be a first machine when none is found, also when only this one answers", async () => {
    await show(async () => listOf(SELF));
    await click(WORDS.join);
    expect(host.textContent).toContain(WORDS.none_found);
    expect(button("Continue")).toBeUndefined();
    await click(WORDS.first);
    expect(save.mock.calls).toEqual([["first"]]);
  });

  it("says why a search failed and can look again", async () => {
    const list = vi.fn<() => Promise<NodeList>>().mockRejectedValueOnce(new Error("no network")).mockResolvedValueOnce(listOf(OFFICE));
    await show(list);
    await click(WORDS.join);
    expect(host.querySelector('[role="alert"]')?.textContent).toContain("no network");
    await click("Look again");
    expect(button("office")).toBeDefined();
  });

  it("acts once on a double click", async () => {
    let finish = () => undefined as void;
    await show(async () => listOf());
    save.mockImplementationOnce(() => new Promise<undefined>((resolve) => { finish = () => resolve(undefined); }));
    await act(async () => { button(WORDS.first)!.click(); button(WORDS.first)!.click(); });
    await act(async () => finish());
    expect(save).toHaveBeenCalledOnce();
    expect(done).toHaveBeenCalledOnce();
  });
});

describe("the app's first start", () => {
  const sent: { type: string; kind?: string; values?: object }[] = [];
  const start = async (question: unknown, prefs = {}, accountReady = false) => {
    sent.length = 0;
    window.electronBridge = {
      sendMessageFromView: async (message: { type: string; kind?: string; message?: { id?: number; method?: string } }) => {
        sent.push(message);
        if (message.type === "node/install-question") {
          if (question instanceof Error) throw question;
          return question;
        }
        if (message.type === "account/state" && accountReady) return ACCOUNT_FREE_NODE;
        if (message.type === "node/list") return listOf(OFFICE);
        if (message.type === "work/start") return { served_model: "test-model", started: true };
        if (message.type === "work/target") return { cwd: null, thread: null };
        if (message.type === "work/airgapped") return { level: "off", source: "the test" };
        if (message.type === "prefs/read") return prefs;
        if (message.type === "work/send" && message.message?.method && message.message.id !== undefined) {
          const list = /\/(?:list|readDirectory)$/.test(message.message.method);
          queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
            data: { channel: "work://message", payload: { id: message.message!.id, result: list ? { data: [], entries: [], nextCursor: null } : { config: {}, requirements: null } } },
          })));
        }
        return null;
      },
    } as unknown as typeof window.electronBridge;
    const { App } = await import("./App");
    await act(async () => root.render(<App />));
  };
  // Reading the whole app takes longer than a wait below may. It decides once, as it is read, whether
  // it runs in the desktop app.
  beforeAll(async () => {
    window.ragonWindowType = "electron";
    await import("./App");
  }, 60_000);
  afterAll(() => { delete window.ragonWindowType; });
  const dialog = (name: string) => host.querySelector(`[role="dialog"][aria-label="${name}"]`);

  it("asks a new node before the welcome page, saves the answer and goes on to it", async () => {
    await start(QUESTION);
    await vi.waitFor(() => expect(dialog(WORDS.question)).not.toBeNull());
    expect(dialog("Welcome to Ragon")).toBeNull();
    await click(WORDS.first);
    await vi.waitFor(() => expect(dialog("Welcome to Ragon")).not.toBeNull());
    expect(dialog(WORDS.question)).toBeNull();
    expect(sent).toContainEqual({ type: "node/install-kind", kind: "first" });
    expect(sent.some((message) => message.type === "node/list")).toBe(false);
  });

  it("#7040 covers the workspace below the title row with the first-machine question", async () => {
    const stylesheet = document.createElement("style");
    stylesheet.textContent = workspaceStyles;
    document.head.append(stylesheet);
    host.style.setProperty("--title-row", "36px");
    try {
      await start(QUESTION);
      await vi.waitFor(() => expect(dialog(WORDS.question)).not.toBeNull());
      const overlay = dialog(WORDS.question)!.parentElement!;
      const style = getComputedStyle(overlay);
      expect(style.position).toBe("fixed");
      expect(style.getPropertyValue("inset")).toMatch(/^36px 0(?:px)? 0(?:px)?(?: 0(?:px)?)?$/);
    } finally {
      stylesheet.remove();
    }
  });

  it("goes straight to the welcome page on a client, and when the question cannot be read", async () => {
    await start({ ask: false, self: null, command: null });
    await vi.waitFor(() => expect(dialog("Welcome to Ragon")).not.toBeNull());
    expect(dialog(WORDS.question)).toBeNull();
    act(() => root.unmount());
    root = createRoot(host);
    await start(new Error("unknown message"));
    await vi.waitFor(() => expect(dialog("Welcome to Ragon")).not.toBeNull());
  });

  it("#6472 keeps Tab and Shift+Tab in the visible Welcome controls", async () => {
    await start({ ask: false, self: null, command: null });
    await vi.waitFor(() => expect(dialog("Welcome to Ragon")).not.toBeNull());
    const welcome = dialog("Welcome to Ragon");
    expect(welcome).toBeInstanceOf(HTMLDialogElement);
    expect((welcome as HTMLDialogElement).open).toBe(true);
    expect(welcome?.getAttribute("aria-modal")).toBe("true");
    const skip = button("Not now");
    expect(document.activeElement).toBe(skip);
    const pressTab = (back: boolean) => act(async () => {
      document.activeElement?.dispatchEvent(new KeyboardEvent("keydown", {
        key: "Tab", shiftKey: back, bubbles: true, cancelable: true,
      }));
    });
    const enabled = welcome!.querySelectorAll<HTMLButtonElement>("button:not(:disabled)");
    await pressTab(true);
    expect(document.activeElement).toBe(enabled[enabled.length - 1]);
    await pressTab(false);
    expect(document.activeElement).toBe(skip);
    await click("Not now");
    expect(dialog("Welcome to Ragon")).toBeNull();
    await vi.waitFor(() => expect(document.activeElement).toBe(host.querySelector('.rail-button[aria-label="Home"]')));
    expect(sent).toContainEqual(expect.objectContaining({ type: "prefs/write", values: { welcomed: true } }));
  });

  it("#6472 keeps focus on Welcome while continuing to the selected destination", async () => {
    await start({ ask: false, self: null, command: null }, {}, true);
    await vi.waitFor(() => expect(dialog("Welcome to Ragon")).not.toBeNull());
    // The card of first steps in the sidebar has buttons of the same names.
    const press = (label: string) => act(async () => {
      [...dialog("Welcome to Ragon")!.querySelectorAll("button")].find((each) => each.textContent?.startsWith(label))!.click();
    });
    await press("Ask a question");
    await press("Continue");
    expect(document.activeElement?.textContent).toBe("Two things worth knowing");
    await press("Continue");
    expect(document.activeElement?.textContent).toBe("You are set");
    await press("Start");
    expect(dialog("Welcome to Ragon")).toBeNull();
    await vi.waitFor(() => expect(document.activeElement).toBe(host.querySelector(".composer textarea")));
  });

  it("asks nobody who has started the app before", async () => {
    await start(QUESTION, { welcomed: true });
    await vi.waitFor(() => expect(host.querySelector(".composer textarea")).not.toBeNull());
    expect(dialog(WORDS.question)).toBeNull();
    expect(sent.some((message) => message.type === "node/install-question")).toBe(false);
  });

  const again = () => { act(() => root.unmount()); root = createRoot(host); };
  const wrote = (installJoin: boolean) => sent.some((message) => message.type === "prefs/write" && JSON.stringify(message).includes(`"installJoin":${installJoin}`));

  it("brings the question back at each start after a join was chosen, until the machine is paired (#1410)", async () => {
    await start(QUESTION);
    await vi.waitFor(() => expect(dialog(WORDS.question)).not.toBeNull());
    await click(WORDS.join);
    await click("office");
    await click("Continue");
    await vi.waitFor(() => expect(dialog("Welcome to Ragon")).not.toBeNull());
    expect(sent.some((message) => message.type === "node/install-kind")).toBe(false);
    expect(wrote(true)).toBe(true);
    // The next start: the welcome page was seen, the primary has not added this machine.
    again();
    await start(QUESTION, { welcomed: true, installJoin: true });
    await vi.waitFor(() => expect(dialog(WORDS.question)).not.toBeNull());
    expect(wrote(false)).toBe(false);
    // Another answer ends it.
    await click(WORDS.first);
    await vi.waitFor(() => expect(dialog(WORDS.question)).toBeNull());
    expect(dialog("Welcome to Ragon")).toBeNull();
    expect(sent).toContainEqual({ type: "node/install-kind", kind: "first" });
    expect(wrote(false)).toBe(true);
    // Paired in the meantime: no question, and it is not looked for again.
    again();
    await start({ ask: false, self: null, command: null }, { welcomed: true, installJoin: true });
    await vi.waitFor(() => expect(wrote(false)).toBe(true));
    expect(dialog(WORDS.question)).toBeNull();
  });

  it("does not bring it back when the agent's server starts again under the open window (#1410)", async () => {
    await start(QUESTION);
    await vi.waitFor(() => expect(dialog(WORDS.question)).not.toBeNull());
    await click(WORDS.join);
    await click("office");
    await click("Continue");
    await vi.waitFor(() => expect(dialog("Welcome to Ragon")).not.toBeNull());
    const asked = () => sent.filter((message) => message.type === "node/install-question").length;
    expect(asked()).toBe(1);
    await act(async () => { window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://exit", payload: 1 } })); });
    const retry = await vi.waitFor(() => (button("Start again") ?? button("Try again"))!);
    expect(retry).toBeDefined();
    await act(async () => retry.click());
    await vi.waitFor(() => expect(asked()).toBe(2));
    await vi.waitFor(() => expect(dialog("Welcome to Ragon")).not.toBeNull());
    expect(dialog(WORDS.question)).toBeNull();
  });
});
