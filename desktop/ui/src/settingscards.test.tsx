// @vitest-environment happy-dom
// Settings' pages as a person sees them (tracker #967): every group a card, every on/off a switch row,
// the navigation with its icons, the profile's head and the pet's picture cards.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import * as bridge from "./bridge";
import { adminLocales, type AdminLocale } from "./i18n";
import { desktopLabel, DesktopLanguage } from "./i18n/desktop";
import { KEYMAP } from "./keymap";
import { DEFAULT_PREFS, type Prefs } from "./prefs";
import { pullRequestDescription } from "./prtext";
import { ScriptedServer } from "./scripted-server";
import { commitMessage } from "./turns";
import { SettingsDialog, type SettingsPage, type SettingsProps } from "./SettingsDialog";

vi.mock("./bridge", async (original) => ({
  ...(await original<typeof import("./bridge")>()),
  // As the real one answers for the window: the desktop app only.
  git: { available: () => window.ragonWindowType === "electron" },
  preview: { available: () => true, clear: vi.fn() },
  recall: { available: () => true },
  memoryFiles: { available: () => true, list: vi.fn(async () => [{ name: "memory_summary.md", about: "the summary", text: "- Prefers tabs.", cut: false, version: "v1" }]), save: vi.fn() },
  worktrees: { list: vi.fn(async () => []) },
  writePersonal: vi.fn(async () => null),
  openConfig: vi.fn(async () => {}),
  nodes: { list: vi.fn(async () => ({ thisMachine: "client", nodes: [], rememberedAway: null, hint: null })), use: vi.fn() },
  statusText: vi.fn(async () => "Signal: not set up"),
  remoteAwakeAvailable: vi.fn(async () => false),
  sshConnections: { list: vi.fn(async () => [{ alias: "box", enabled: false, endpoint: null }]), update: vi.fn() },
  readPersonal: vi.fn(async () => null),
  insights: vi.fn(async () => ({ sessions: 3, days: 2, lifetimeTokens: 48210, peakDay: null, currentStreak: 1, longestStreak: 2, longestSession: null })),
  chooseImage: vi.fn(async () => "/home/you/cat.png"),
  // The editors the main process found on this machine: two, so that a choice can be told from the first one.
  listEditors: vi.fn(async () => [{ id: "code", name: "VS Code", command: "/usr/bin/code" }, { id: "zed", name: "Zed", command: "/usr/bin/zedit" }]),
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.clearAllMocks();
  // The desktop app, for which the mocked git above answers yes; the last group also opens the page on other hosts.
  window.ragonWindowType = "electron";
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.ragonWindowType;
});

async function show(page: SettingsPage, extra: Partial<SettingsProps> = {}, locale: AdminLocale | null = null) {
  const props: SettingsProps = {
    page, setPage: vi.fn(), prefs: DEFAULT_PREFS, onChange: vi.fn(), onClose: vi.fn(),
    worktrees: { root: null, autoCleanup: true, keep: 15, acrossRepos: false } as SettingsProps["worktrees"], onWorktree: vi.fn(),
    listArchived: async () => [], unarchive: async () => {}, notice: vi.fn(),
    readConfig: vi.fn(async () => ({ features: { memories: true } })), writeConfig: vi.fn(async () => {}),
    memoryStatus: async () => ({ v2ConsolidatedThreads: 7, v2Ready: true }), resetMemories: async () => {},
    ...extra,
  };
  await act(async () => root.render(<DesktopLanguage.Provider value={locale}><SettingsDialog {...props} language={locale ? { locale, choice: locale } as SettingsProps["language"] : undefined} /></DesktopLanguage.Provider>));
  return props;
}

const main = () => host.querySelector("main.settings-page")!;
const box = (name: string) => main().querySelector<HTMLInputElement>(`input[type="checkbox"][aria-label="${name}"]`);

describe("every Settings group is the one card", () => {
  for (const page of ["appearance", "personalization", "notifications", "connections", "documents", "browser", "suggestions", "agents", "pets"] as const) {
    it(`${page}: no bare fieldset, and every checkbox is a switch in a row`, async () => {
      await show(page);
      const groups = [...main().querySelectorAll("fieldset")];
      expect(groups.length).toBeGreaterThan(0);
      for (const group of groups) expect(group.classList.contains("setting-card"), group.outerHTML.slice(0, 120)).toBe(true);
      for (const input of main().querySelectorAll('input[type="checkbox"]')) {
        expect(input.classList.contains("switch")).toBe(true);
        expect(input.closest(".setting-row")).not.toBeNull();
      }
    });
  }

  it("Appearance keeps its groups in order and its theme tools one size, by name", async () => {
    const props = await show("appearance", { prefs: { ...DEFAULT_PREFS, appearance: { accent: "#7c3aed" } } });
    expect([...main().querySelectorAll("legend")].map((legend) => legend.textContent)).toEqual(["Mode", "Theme"]);
    // The colours and the fonts are rows of the Theme card; the rest waits behind Advanced (tracker #968).
    const theme = [...main().querySelectorAll("fieldset")].find((group) => group.querySelector("legend")?.textContent === "Theme")!;
    expect([...theme.querySelectorAll(".setting-title")].map((title) => title.textContent)).toEqual(["Theme file", "Accent", "Background", "Foreground", "Interface font", "Code font"]);
    expect(theme.querySelector(".colour-pill")?.textContent).toBe("#7c3aed");
    expect(main().querySelector("details.setting-more:not([open]) > summary")?.textContent).toBe("Advanced");
    const tools = [...main().querySelectorAll<HTMLButtonElement>(".theme-tools > button.icon")];
    expect(tools.map((tool) => tool.getAttribute("aria-label"))).toEqual(["Import", "Copy to a file", "Back to Ragon's own"]);
    const picker = main().querySelector<HTMLInputElement>('input[aria-label="Import a theme file"]')!;
    const picked = vi.spyOn(picker, "click");
    act(() => tools[0].click());
    expect(picked).toHaveBeenCalledTimes(1);
    act(() => tools[2].click());
    expect(props.onChange).toHaveBeenCalledWith({ appearance: {} });
  });

  it("the memory switches write their own keys, the outside one inverted", async () => {
    const props = await show("personalization");
    expect(box("Memories")?.checked).toBe(true);
    await act(async () => box("Include chats that used the web or an MCP server")!.click());
    expect(props.writeConfig).toHaveBeenCalledWith("memories.disable_on_external_context", true);
    await act(async () => box("Let the agent search your earlier Ask questions")!.click());
    expect(props.onChange).toHaveBeenCalledWith({ recallQuestions: true });
    expect(main().textContent).toContain("7 chats remembered");
    expect([...main().querySelectorAll("h4")].map((h) => h.textContent)).toEqual(["Memory", "Custom instructions"]);
  });

  it("the archived chats are in a card, also when there are none, and what cannot be undone is one short button (tracker #964)", async () => {
    await show("archived", { listArchived: async () => [] });
    expect(main().querySelector(".setting-rows > .empty")?.textContent).toBe("No archived chats.");
    await show("archived", { listArchived: async () => [{ id: "t1", name: "Old plan", cwd: "/work/site", updatedAt: 1 }] as never });
    expect(main().querySelector(".setting-rows > table.archived")?.textContent).toContain("Old plan");
    await show("personalization");
    const wipe = main().querySelector(".setting-control > .danger-button");
    expect([wipe?.textContent, wipe?.getAttribute("aria-label")]).toEqual(["Delete", "Delete the memories"]);
    expect(wipe?.querySelector("svg path")).not.toBeNull();
  });

  it("Personalization saves with a plain button, and Configuration says under its title what it is (tracker #965)", async () => {
    await show("personalization");
    expect([...main().querySelectorAll("button")].filter((button) => button.textContent === "Save").length).toBeGreaterThan(0);
    expect(main().querySelector("button.primary")).toBeNull();
    await show("configuration");
    expect(main().querySelector(".page-subtitle > p")?.textContent).toBe("What a new chat starts from, shared with ragon.");
  });

  it("Hooks has its line under the title and reads the hooks again on Reload hooks (tracker #965)", async () => {
    const request = vi.fn(async (_method: string) => ({ data: [] }));
    await show("hooks", { customize: { client: { request }, listen: () => () => {}, cwd: null, airgapped: false } as unknown as SettingsProps["customize"] });
    const asked = () => request.mock.calls.filter(([method]) => method === "hooks/list").length;
    const before = asked();
    const reload = main().querySelector<HTMLButtonElement>(".page-subtitle > p + button")!;
    expect(reload.textContent).toBe("Reload hooks");
    await act(async () => reload.click());
    expect(asked()).toBe(before + 1);
  });

  it("each mode shows a small window in that theme's colours, still a radio by name (tracker #968)", async () => {
    const props = await show("appearance", { prefs: { ...DEFAULT_PREFS, theme: "dark" } });
    const modes = [...main().querySelectorAll<HTMLButtonElement>('[role="radiogroup"] [role="radio"]')];
    expect(modes.map((mode) => [mode.getAttribute("aria-label"), mode.getAttribute("aria-checked"), mode.querySelector(".theme-tile")?.className])).toEqual([
      ["System", "false", "theme-tile system"], ["Light", "false", "theme-tile light"], ["Dark", "true", "theme-tile dark"],
    ]);
    act(() => modes[1].click());
    expect(props.onChange).toHaveBeenCalledWith({ theme: "light" });
  });

  it("the shortcuts are two-line rows in a card, with a button and no text link for every change (tracker #968)", async () => {
    const props = await show("shortcuts", { prefs: { ...DEFAULT_PREFS, keyOverrides: { toggleSidebar: ["Ctrl+B", "Ctrl+Alt+Y"], searchChats: [] } } });
    const row = (label: string) => [...main().querySelectorAll(".setting-rows.table-card tr")].find((entry) => entry.querySelector(".setting-title")?.textContent === label)!;
    const names = (line: Element) => [...line.querySelectorAll("button")].map((button) => button.getAttribute("aria-label"));
    const sidebar = row("Toggle sidebar");
    expect(sidebar.querySelector(".setting-note")?.textContent).toBe("Shows or hides the list of chats.");
    expect([...sidebar.querySelectorAll(".key-line")].map(names)).toEqual([["Edit", "Reset", "Add a key", "Delete"], ["Edit", "Delete"]]);
    expect(names(row("Search chats").querySelector(".key-line")!)).toEqual(["Reset", "Set a key"]);
    expect(main().querySelector("table .link-button")).toBeNull();
    // A card to every group, and recording inside the search field (tracker #969).
    expect([...main().querySelectorAll("fieldset > h4")].map((title) => title.textContent)).toEqual(["General", "Chats", "Input", "Workspace"]);
    expect(main().querySelector('.shortcut-find > button[aria-label="Record keys"] svg')).not.toBeNull();
    act(() => sidebar.querySelectorAll<HTMLButtonElement>('button[aria-label="Delete"]')[1].click());
    expect(props.onChange).toHaveBeenCalledWith({ keyOverrides: { toggleSidebar: ["Ctrl+B"], searchChats: [] } });
    act(() => sidebar.querySelector<HTMLButtonElement>('button[aria-label="Add a key"]')!.click());
    expect(sidebar.querySelectorAll(".key-line")).toHaveLength(3);
    expect(sidebar.querySelector(".key-line:last-child > button.recording")).not.toBeNull();
  });

  it("the shortcuts page speaks the chosen language, its search, its buttons and its refusal too (tracker #939)", async () => {
    const prefs = { ...DEFAULT_PREFS, keyOverrides: { toggleSidebar: ["Ctrl+B", "Ctrl+Alt+Y"], searchChats: [] } };
    const shown = () => main().textContent + [...main().querySelectorAll("[title], [aria-label], [placeholder]")]
      .flatMap((node) => ["title", "aria-label", "placeholder"].map((name) => `\n${node.getAttribute(name) ?? ""}`)).join("");
    const search = (value: string) => act(async () => {
      const field = main().querySelector<HTMLInputElement>('input[type="search"]')!;
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, value);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const titles = () => [...main().querySelectorAll(".setting-title")].map((title) => title.textContent);
    /** Ctrl+N, which a new chat has, pressed for the sidebar's second key. */
    const clash = async (edit: string) => {
      await act(async () => main().querySelectorAll<HTMLButtonElement>(`.key-line button[title="${edit}"]`)[0].click());
      await act(async () => main().querySelector(".key-line .recording")!.dispatchEvent(new KeyboardEvent("keydown", { key: "n", code: "KeyN", ctrlKey: true, bubbles: true })));
      const refused = main().querySelector(".notice")?.textContent;
      await act(async () => main().querySelector(".key-line .recording")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })));
      return refused;
    };

    const props = await show("shortcuts", { prefs }, "pt");
    expect(main().querySelector("h3")?.textContent).toBe("Atalhos de teclado");
    expect(host.querySelector('.settings-nav button[aria-current="page"]')?.textContent).toBe("Atalhos de teclado");
    expect([...main().querySelectorAll("fieldset > h4")].map((title) => title.textContent)).toEqual(["Geral", "Conversas", "Entrada", "Área de trabalho"]);
    expect(titles()).toHaveLength(KEYMAP.length);
    expect(titles()).toContain("Limpar o terminal — terminal");
    expect(titles()).toContain("Enviar a mensagem — caixa de mensagem");
    const words = shown();
    for (const action of KEYMAP) {
      expect(words, action.id).not.toContain(action.note);
      expect(titles().map((title) => title!.split(" — ")[0]), action.id).not.toContain(action.label);
    }
    expect(words).not.toMatch(/Search|Record|Reset|Add a|Set a|Edit |Delete|No key|composer|approval|preview/);
    await search("barra lateral");
    expect(titles()).toEqual(["Mostrar ou ocultar a barra lateral"]);
    await search("sidebar");
    expect(titles()).toEqual([]);
    expect(main().querySelector(".empty")?.textContent).toBe("Nenhum atalho corresponde.");
    await search("");
    expect(await clash("Editar Ctrl+Alt+Y")).toBe("Ctrl+N já está em uso: Nova conversa");
    expect(props.onChange).not.toHaveBeenCalled();

    const rows = [...new Set(KEYMAP.map((action) => action.group))].flatMap((group) => KEYMAP.filter((action) => action.group === group));
    for (const locale of [null, "en"] as const) {
      await show("shortcuts", { prefs }, locale);
      expect(main().querySelector("h3")?.textContent).toBe("Keyboard shortcuts");
      expect(titles()).toEqual(rows.map((action) => action.label + (action.context === "global" ? "" : ` — ${action.context}`)));
      expect([...main().querySelectorAll(".setting-note")].map((note) => note.textContent)).toEqual(rows.map((action) => action.note));
      expect(await clash("Edit Ctrl+Alt+Y")).toMatch(/^Ctrl\+N is taken: Ctrl\+N in global: \w+ and \w+$/);
    }
  });

  it("the notes under Personalization's settings name no path (tracker #968)", async () => {
    await show("personalization");
    for (const note of main().querySelectorAll(".setting-note")) expect(note.textContent).not.toMatch(/~\/|\/home\//);
  });

  const press = (name: string) => act(async () => (main().querySelector<HTMLButtonElement>(`button[aria-label="${name}"]`) ?? [...main().querySelectorAll("button")].find((button) => button.textContent === name)!).click());
  const choose = (element: HTMLSelectElement | HTMLTextAreaElement, value: string, event: string) => act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), "value")!.set!.call(element, value);
    element.dispatchEvent(new Event(event, { bubbles: true }));
  });

  it("a font is chosen from a short list, another by its name (tracker #969)", async () => {
    const props = await show("appearance");
    const font = main().querySelector<HTMLSelectElement>('select[aria-label="Interface font"]')!;
    expect([...font.options].map((option) => option.textContent)).toEqual(["System", "Inter", "Atkinson Hyperlegible", "Other…"]);
    expect(main().querySelector('input[aria-label="Interface font, by name"]')).toBeNull();
    await choose(font, "Inter, sans-serif", "change");
    expect(props.onChange).toHaveBeenLastCalledWith({ appearance: { fontUi: "Inter, sans-serif" } });
    await show("appearance", { prefs: { ...DEFAULT_PREFS, appearance: { fontUi: "Fira Sans" } } });
    expect(main().querySelector<HTMLInputElement>('input[aria-label="Interface font, by name"]')?.value).toBe("Fira Sans");
    expect(font.value).toBe("other");
  });

  it("the words and the instructions are written in a dialog, dropped only when asked (tracker #969)", async () => {
    const props = await show("voice", { prefs: { ...DEFAULT_PREFS, dictationWords: ["Ragon"] } });
    expect(main().querySelector("textarea")).toBeNull();
    expect([...main().querySelectorAll("h4")].map((title) => title.textContent)).toEqual(["Dictation", "Dictionary"]);
    expect(main().querySelector(".setting-control > kbd")?.textContent).toBe("Ctrl+Shift+V");
    await press("Manage the words");
    await choose(main().querySelector("dialog textarea")!, "Ragon\nNVFP4\n", "input");
    const asked = vi.fn(() => false);
    vi.stubGlobal("confirm", asked);
    await press("Cancel");
    expect(asked).toHaveBeenCalledTimes(1);
    expect(main().querySelector("dialog")).not.toBeNull();
    vi.unstubAllGlobals();
    await act(async () => [...main().querySelectorAll<HTMLButtonElement>("dialog button")].find((button) => button.textContent === "Save")!.click());
    expect(props.onChange).toHaveBeenCalledWith({ dictationWords: ["Ragon", "NVFP4"] });
    expect(main().querySelector("dialog")).toBeNull();
    await show("personalization");
    await press("Edit the personal instructions");
    await choose(main().querySelector("dialog textarea")!, "Small commits.", "input");
    await act(async () => [...main().querySelectorAll<HTMLButtonElement>("dialog button")].find((button) => button.textContent === "Save")!.click());
    expect(bridge.writePersonal).toHaveBeenCalledWith("Small commits.", "");
    expect(main().textContent).toContain("Saved. New chats read it.");
  });

  it("bug #6543: personal instructions that changed keep what was typed and show the new text on the next Edit", async () => {
    const personal = (text: string) => ({ path: "/home/you/.ragon/AGENTS.md", text, version: `v:${text}` });
    vi.mocked(bridge.readPersonal).mockResolvedValueOnce(personal("shown")).mockResolvedValueOnce(personal("newest"));
    vi.mocked(bridge.writePersonal).mockResolvedValueOnce("changed");
    await show("personalization");
    const box = () => main().querySelector<HTMLTextAreaElement>("dialog textarea");
    const save = () => act(async () => [...main().querySelectorAll<HTMLButtonElement>("dialog button")].find((button) => button.textContent === "Save")!.click());
    await press("Edit the personal instructions");
    await choose(box()!, "typed", "input");
    await save();
    expect(box()?.value).toBe("typed");
    expect(bridge.writePersonal).toHaveBeenLastCalledWith("typed", "v:shown");
    expect(main().textContent).not.toContain("Saved. New chats read it.");
    // The dialog is modal: what happened is said inside it, not behind it.
    expect(main().querySelector("dialog [role=alert]")?.textContent).toMatch(/not saved.*still in the box.*Save replaces it/);
    vi.stubGlobal("confirm", () => true);
    await press("Cancel");
    vi.unstubAllGlobals();
    await press("Edit the personal instructions");
    expect(box()!.value).toBe("newest");
    expect(main().querySelector("dialog [role=alert]")).toBeNull();
    await choose(box()!, "merged", "input");
    await save();
    expect(bridge.writePersonal).toHaveBeenLastCalledWith("merged", "v:newest");
  });

  it("Worktrees saves only a whole auto-delete limit from 1 to 200 (#6503)", async () => {
    const { onWorktree } = await show("worktrees");
    const field = main().querySelector<HTMLInputElement>('input[aria-label="Auto-delete limit"]')!;
    const edit = async (value: string) => {
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, value);
        field.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => field.dispatchEvent(new FocusEvent("focusout", { bubbles: true })));
    };
    expect(field.value).toBe("15");
    for (const invalid of ["201", "0", "1.5", ""]) {
      await edit(invalid);
      expect(onWorktree).not.toHaveBeenCalled();
      expect(field.getAttribute("aria-invalid")).toBe("true");
    }
    await edit("29");
    expect(onWorktree).toHaveBeenCalledExactlyOnceWith("worktree-keep-count", 29);
    expect(field.getAttribute("aria-invalid")).not.toBe("true");
  });

  it("Worktrees lists what Ragon made for the projects, by name, and reads it again on Refresh (tracker #969)", async () => {
    vi.mocked(bridge.worktrees.list).mockImplementation(async (folder) => {
      if (folder === "/work/gone") throw new Error("no repository");
      return [{ root: "/wt/a1", cwd: "/wt/a1", sourceRoot: "/work/site", sourceCwd: "/work/site", headSha: "0123456789ab", branch: null, modified: 1 }, { root: "/wt/b2", cwd: "/wt/b2", sourceRoot: "/work/site", sourceCwd: "/work/site", headSha: "ffff", branch: "fix-nav", modified: 2 }];
    });
    await show("worktrees", { projectFolders: ["/work/site", "/work/gone", "/work/site/docs"] });
    const list = main().querySelector('fieldset[aria-label="Your worktrees"]')!;
    expect([...list.querySelectorAll(".setting-row")].map((row) => row.textContent)).toEqual(["fix-navFrom site", "At 01234567From site"]);
    vi.mocked(bridge.worktrees.list).mockResolvedValue([]);
    await press("Refresh");
    expect(list.querySelector(".empty")?.textContent).toBe("No worktrees yet.");
    expect(main().querySelector('input[aria-label="Worktree root"]')).toBeNull();
    await press("Change the worktree root");
    expect(main().querySelector('input[aria-label="Worktree root"]')).not.toBeNull();
  });

  it.each([...adminLocales])("Worktrees marks a checkout whose creation was interrupted (#5989), in %s", async (locale) => {
    const entry = { cwd: "/wt", sourceRoot: "/work/site", sourceCwd: "/work/site", headSha: "0123456789ab", owner: null, permanent: false };
    vi.mocked(bridge.worktrees.list).mockResolvedValue([
      { ...entry, root: "/wt/whole", branch: "whole", modified: 2, incomplete: false },
      { ...entry, root: "/wt/cut", branch: "cut", modified: 1, incomplete: true },
    ]);
    await show("worktrees", { projectFolders: ["/work/site"] }, locale);
    const notes = [...main().querySelectorAll(".setting-row")].filter((row) => ["whole", "cut"].includes(row.querySelector(".setting-title")!.textContent!))
      .map((row) => row.querySelector(".setting-note")!.textContent!);
    expect(notes).toHaveLength(2);
    expect(notes[1].startsWith(notes[0])).toBe(true);
    const mark = notes[1].slice(notes[0].length).trim();
    expect(mark).not.toBe("");
    if (locale === "en") expect(notes).toEqual(["From site", "From site · Not finished: its creation was interrupted or is still running, so files may be missing."]);
  });

  it("General shows the terminal's shell as a path, and Change opens its field (tracker #969)", async () => {
    const onChange = vi.fn();
    const field = () => main().querySelector<HTMLInputElement>('input[aria-label="Terminal shell"]');
    const row = () => [...main().querySelectorAll(".setting-row")].find((entry) => entry.querySelector(".setting-title")?.textContent === "Terminal shell")!;
    const type = (value: string) => act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field()!, value);
      field()!.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const key = (name: string) => act(async () => { field()!.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true })); });
    const props = await show("general", { onChange });
    expect(field()).toBeNull();
    expect(row().querySelector("code.setting-path")?.textContent).toBe("$SHELL");
    await press("Change the terminal shell");
    await type(" /usr/bin/fish ");
    await key("Escape");
    expect(field()).toBeNull();
    expect(props.onClose).not.toHaveBeenCalled();
    expect(onChange).not.toHaveBeenCalled();
    await press("Change the terminal shell");
    expect(field()!.value).toBe("");
    await type(" /usr/bin/fish ");
    await key("Enter");
    expect(onChange.mock.calls).toEqual([[{ terminalShell: "/usr/bin/fish" }]]);
    await show("general", { onChange, prefs: { ...DEFAULT_PREFS, terminalShell: "/usr/bin/fish" } });
    expect(row().querySelector("code.setting-path")?.textContent).toBe("/usr/bin/fish");
    await press("Change the terminal shell");
    await type("");
    await act(async () => field()!.blur());
    expect(onChange.mock.calls[1]).toEqual([{ terminalShell: null }]);
  });

  it("Notifications shows no half-loaded line, and what a terminal does is folded away (tracker #969)", async () => {
    let answer = (_text: string) => {};
    vi.mocked(bridge.statusText).mockImplementationOnce(() => new Promise((resolve) => { answer = resolve; }));
    await show("notifications");
    expect(main().querySelector(".status-text")).toBeNull();
    expect(main().textContent).not.toMatch(/Looking…|Refresh/);
    await act(async () => answer("Signal: not set up"));
    expect(main().querySelector(".status-text")?.textContent).toBe("Signal: not set up");
    expect(main().querySelector("details:not([open]) code")?.textContent).toBe("ragon signal setup");
    expect([...main().querySelectorAll("h4")].map((title) => title.textContent)).toEqual(["On this computer", "Messenger bridges"]);
  });

  it("lists internet sessions and revokes the selected session from Devices", async () => {
    document.documentElement.dataset.publicSession = "1";
    const sessions = [{ handle: "other", current: false, last_seen: 100 }, { handle: "this", current: true, last_seen: 200 }];
    const request = vi.fn(async (path: string, init?: RequestInit) => {
      if (path === "/auth/sessions" && !init?.method) return Response.json({ sessions });
      if (path === "/auth/sessions/other" && init?.method === "DELETE") {
        sessions.shift();
        return new Response(null, { status: 204 });
      }
      throw new Error("unexpected request");
    });
    vi.stubGlobal("fetch", request);
    try {
      await show("connections", { connection: { pane: "devices" } });
      const group = main().querySelector('fieldset[aria-label="Internet sessions"]')!;
      expect(group.querySelectorAll("li")).toHaveLength(2);
      expect(group.querySelector("a")?.getAttribute("href")).toBe("/auth/signout");
      await act(async () => group.querySelector("button")!.click());
      expect(group.querySelectorAll("li")).toHaveLength(1);
      expect(request).toHaveBeenCalledWith("/auth/sessions/other", { method: "DELETE" });
    } finally {
      vi.unstubAllGlobals();
      delete document.documentElement.dataset.publicSession;
    }
  });

  it("Devices says that a phone signs in with a Ragon username and password", async () => {
    const devices = { connection: { pane: "devices" } } as const;
    const card = (locale: AdminLocale | null = null) =>
      [...main().querySelectorAll("fieldset")].find((item) => item.getAttribute("aria-label") === desktopLabel("pairingAndRemote", locale))!;
    const note = (locale: AdminLocale | null = null) => card(locale).querySelector(".setting-row .setting-note")?.textContent;

    await show("connections", devices);
    expect(note()).toMatch(/a phone or another computer.*sign in with a Ragon username and password/i);
    expect(note()).toMatch(/ragon login.*first account/);
    expect(note()).not.toMatch(/pairing code/);
    const commands = [...card().querySelectorAll("details code")].map((item) => item.textContent);
    expect(commands).toContain("ragon login");
    expect(commands).not.toContain("ragon web pair");
    expect(commands).toContain("ragon node remote join --code <code>");

    const english = note();
    for (const locale of adminLocales.filter((locale) => locale !== "en")) {
      await show("connections", devices, locale);
      expect(note(locale), locale).toBe(desktopLabel("pairingAndRemoteNote", locale));
      expect(note(locale), locale).not.toBe(english);
      expect(note(locale), locale).toContain("ragon login");
    }
  });

  it.each([
    ["pt", /celular.*nome de usuário e uma senha do Ragon/],
    ["ha", /node da ke wani wuri a intanet/],
  ] as const)("Devices uses the expected pairing terminology in %s", async (locale, wording) => {
    await show("connections", { connection: { pane: "devices" } }, locale);
    const card = [...main().querySelectorAll("fieldset")]
      .find((item) => item.getAttribute("aria-label") === desktopLabel("pairingAndRemote", locale));
    expect(card?.querySelector(".setting-row .setting-note")?.textContent).toMatch(wording);
  });

  it("with memories off the three switches under it wait", async () => {
    await show("personalization", { readConfig: async () => ({}) });
    expect(box("Memories")?.disabled).toBe(false);
    for (const name of ["New chats use what is remembered", "Chats add to the memories", "Include chats that used the web or an MCP server"]) expect(box(name)?.disabled, name).toBe(true);
  });

  /** Writes in a text area the way typing does, then leaves it, which is what saves it. */
  const leave = async (field: HTMLTextAreaElement, text: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, text);
    field.dispatchEvent(new Event("input", { bubbles: true }));
    field.focus();
    field.blur();
  });
  const fileOpen = () => main().querySelector<HTMLSelectElement>('select[aria-label="Default file open destination"]')!;
  const reviewDelivery = () => main().querySelector<HTMLSelectElement>('select[aria-label="Review delivery"]')!;

  it("Files open in offers the editors the app found, and saves the one chosen (test gap #3212)", async () => {
    const onChange = vi.fn();
    await show("general", { onChange });
    expect(bridge.listEditors).toHaveBeenCalledTimes(1);
    expect([...fileOpen().options].map((option) => [option.value, option.textContent])).toEqual([["", "The system's choice"], ["code", "VS Code"], ["zed", "Zed"]]);
    expect(fileOpen().value).toBe("");
    await choose(fileOpen(), "zed", "change");
    expect(onChange.mock.calls).toEqual([[{ editor: "zed" }]]);
    // Opened again, the page shows what was saved, and the system's choice is saved as none.
    onChange.mockClear();
    await show("general", { onChange, prefs: { ...DEFAULT_PREFS, editor: "code" } });
    expect(fileOpen().value).toBe("code");
    await choose(fileOpen(), "", "change");
    expect(onChange.mock.calls).toEqual([[{ editor: null }]]);
  });

  it("Review delivery saves where /review puts its findings (test gap #3189)", async () => {
    const onChange = vi.fn();
    await show("git", { onChange });
    expect([...reviewDelivery().options].map((option) => [option.value, option.textContent])).toEqual([["inline", "Inline, in the chat"], ["detached", "Detached, in a review chat of their own"]]);
    expect(reviewDelivery().value).toBe("inline");
    await choose(reviewDelivery(), "detached", "change");
    expect(onChange.mock.calls).toEqual([[{ reviewDelivery: "detached" }]]);
    // Opened again, the page shows what was saved.
    await act(async () => root.render(<></>));
    await show("git", { onChange, prefs: { ...DEFAULT_PREFS, reviewDelivery: "detached" } });
    expect(reviewDelivery().value).toBe("detached");
    await choose(reviewDelivery(), "inline", "change");
    expect(onChange.mock.calls).toEqual([[{ reviewDelivery: "detached" }], [{ reviewDelivery: "inline" }]]);
  });

  it("the pull-request tab's switch saves off and on (test gap #3196)", async () => {
    const onChange = vi.fn();
    await show("git", { onChange, prefs: { ...DEFAULT_PREFS, pullRequests: true } });
    expect(box("A pull-request tab")?.checked).toBe(true);
    await act(async () => box("A pull-request tab")!.click());
    expect(onChange.mock.calls).toEqual([[{ pullRequests: false }]]);
    await show("git", { onChange, prefs: { ...DEFAULT_PREFS, pullRequests: false } });
    expect(box("A pull-request tab")?.checked).toBe(false);
    await act(async () => box("A pull-request tab")!.click());
    expect(onChange.mock.calls).toEqual([[{ pullRequests: false }], [{ pullRequests: true }]]);
  });

  it("the commit and pull request instructions are saved trimmed, empty as Ragon's own, and reach the prompt each draft is asked from (test gap #3204)", async () => {
    const onChange = vi.fn();
    await show("git", { onChange });
    const field = (name: string) => main().querySelector<HTMLTextAreaElement>(`textarea[aria-label="${name}"]`)!;
    expect([field("Commit instructions").value, field("Pull request instructions").value, field("Commit instructions").placeholder]).toEqual(["", "", "Empty: Ragon's own"]);
    expect(onChange).not.toHaveBeenCalled();
    await leave(field("Commit instructions"), "  Start every message with a Why: line.\n");
    expect(onChange.mock.calls).toEqual([[{ commitPrompt: "Start every message with a Why: line." }]]);
    await leave(field("Pull request instructions"), "\tName the ticket and say how it was tested.  ");
    expect(onChange.mock.calls).toEqual([[{ commitPrompt: "Start every message with a Why: line." }], [{ pullRequestPrompt: "Name the ticket and say how it was tested." }]]);
    // Opened again, the page shows what was saved.
    await act(async () => root.render(<></>));
    const saved = { ...DEFAULT_PREFS, ...Object.assign({}, ...onChange.mock.calls.map(([change]) => change)) } as Prefs;
    await show("git", { onChange, prefs: saved });
    expect([field("Commit instructions").value, field("Pull request instructions").value]).toEqual(["Start every message with a Why: line.", "Name the ticket and say how it was tested."]);
    // A draft is asked from the saved instruction, as the window passes each to its drafter (App.tsx).
    const seen: string[] = [];
    const server = new ScriptedServer({
      "thread/start": () => ({ thread: { id: "draft" } }),
      "turn/start": (params, self) => {
        seen.push((params.input as { text: string }[])[0].text);
        self.notify("turn/completed", { threadId: "draft", turn: { id: "x", status: "completed", items: [], error: null } });
        return { turn: { id: "x" } };
      },
      "thread/unsubscribe": () => ({}),
    });
    const diff = "+retry\n";
    await commitMessage(server.client, server.listen, "/work/project", null, diff, saved.commitPrompt ?? undefined);
    await pullRequestDescription(server.client, server.listen, "/work/project", null, diff, "Retry with backoff", saved.pullRequestPrompt ?? undefined);
    expect(seen).toEqual([`Start every message with a Why: line.\n\n${diff}`, `Name the ticket and say how it was tested.\n\nThe pull request's title: Retry with backoff\n\n${diff}`]);
    // Emptied, an instruction is saved as none: Ragon's own again.
    await leave(field("Commit instructions"), "   ");
    expect(onChange.mock.calls).toEqual([[{ commitPrompt: "Start every message with a Why: line." }], [{ pullRequestPrompt: "Name the ticket and say how it was tested." }], [{ commitPrompt: null }]]);
    await leave(field("Pull request instructions"), "");
    expect(onChange.mock.calls.at(-1)).toEqual([{ pullRequestPrompt: null }]);
  });

  const before = vi.mocked(bridge.memoryFiles.list).getMockImplementation()!;
  afterEach(() => { vi.mocked(bridge.memoryFiles.list).mockReset().mockImplementation(before); vi.mocked(bridge.memoryFiles.save).mockReset(); });
  const remembered = (text: string) => ({ name: "MEMORY.md", about: "the index", text, modified: 1, cut: false, version: `v:${text}` });
  const memoryBox = () => main().querySelector<HTMLTextAreaElement>('textarea[aria-label="MEMORY.md"]');
  const memoryButton = (name: string) => [...main().querySelectorAll<HTMLButtonElement>(".memory-file button")].find((button) => button.textContent === name)!;

  it("#6356 a memory file that changed keeps what was typed, and Undo shows the new text", async () => {
    vi.mocked(bridge.memoryFiles.list).mockResolvedValueOnce([remembered("shown")]).mockResolvedValue([remembered("newest")]);
    vi.mocked(bridge.memoryFiles.save).mockResolvedValue("changed");
    const props = await show("personalization");
    await leave(memoryBox()!, "typed");
    await act(async () => memoryButton("Save").click());
    expect(bridge.memoryFiles.save).toHaveBeenLastCalledWith("MEMORY.md", "typed", "v:shown");
    expect(memoryBox()!.value).toBe("typed");
    const [told] = vi.mocked(props.notice).mock.lastCall as [Error];
    expect(told.message).toMatch(/not saved.*still in the box.*Undo shows the new text/);
    await act(async () => memoryButton("Undo").click());
    expect(memoryBox()!.value).toBe("newest");
  });

  it("#6356 a memory file that went away during the save keeps what was typed", async () => {
    vi.mocked(bridge.memoryFiles.list).mockResolvedValueOnce([remembered("shown")]).mockResolvedValue([]);
    vi.mocked(bridge.memoryFiles.save).mockResolvedValue("changed");
    await show("personalization");
    await leave(memoryBox()!, "typed");
    await act(async () => memoryButton("Save").click());
    expect(memoryBox()?.value).toBe("typed");
  });

  it.each([
    ["went away", [], /not there any more.*still in the box.*copy it/],
    ["grew past the cap", [{ ...remembered("huge"), cut: true }], /too large.*still in the box.*copy it/],
  ])("#6356 says what can still be done when the memory file %s", async (_name, after, words) => {
    vi.mocked(bridge.memoryFiles.list).mockResolvedValueOnce([remembered("shown")]).mockResolvedValue(after);
    vi.mocked(bridge.memoryFiles.save).mockResolvedValue("changed");
    const props = await show("personalization");
    await leave(memoryBox()!, "typed");
    await act(async () => memoryButton("Save").click());
    const [told] = vi.mocked(props.notice).mock.lastCall as [Error];
    expect(told.message).toMatch(words);
    expect(memoryBox()!.value).toBe("typed");
  });

  it("#6356 nothing can be typed into a memory file while it is being saved", async () => {
    vi.mocked(bridge.memoryFiles.list).mockResolvedValueOnce([remembered("shown")]).mockResolvedValue([remembered("typed")]);
    let saved = (_result: null) => {};
    vi.mocked(bridge.memoryFiles.save).mockImplementation(() => new Promise((resolve) => { saved = resolve; }));
    await show("personalization");
    await leave(memoryBox()!, "typed");
    await act(async () => memoryButton("Save").click());
    expect([memoryBox()!.readOnly, memoryButton("Save").disabled, memoryButton("Undo").disabled]).toEqual([true, true, true]);
    await act(async () => saved(null));
    expect(memoryBox()!.readOnly).toBe(false);
  });

  it("#6356 a saved memory file drops the draft and shows what was saved", async () => {
    vi.mocked(bridge.memoryFiles.list).mockResolvedValueOnce([remembered("shown")]).mockResolvedValue([remembered("typed")]);
    vi.mocked(bridge.memoryFiles.save).mockResolvedValue(null);
    const props = await show("personalization");
    await leave(memoryBox()!, "typed");
    await act(async () => memoryButton("Save").click());
    expect(memoryBox()!.value).toBe("typed");
    expect(memoryButton("Undo").disabled).toBe(true);
    expect(props.notice).not.toHaveBeenCalled();
  });
});

describe("the Settings navigation, the profile and the pet", () => {
  it("puts an icon before every page's name and a search pill above them", async () => {
    await show("general");
    const rows = [...host.querySelectorAll(".settings-nav button")];
    expect(rows.length).toBeGreaterThan(15);
    for (const row of rows) expect(row.firstElementChild?.classList.contains("icon-svg"), row.textContent ?? "").toBe(true);
    expect(host.querySelector('.settings-search input[type="search"]')).not.toBeNull();
  });

  it("Profile opens with who is signed in, and says Profile when nobody is", async () => {
    window.ragonWindowType = "electron";
    await show("profile", { profile: { name: "sam", line: "Signed in as sam (admin)" } });
    expect(main().classList.contains("profile-page")).toBe(true);
    expect(main().querySelector(".profile-avatar")?.textContent).toBe("S");
    expect(main().querySelector("h3")?.textContent).toBe("sam");
    expect(main().querySelector(".profile-handle")?.textContent).toBe("Signed in as sam (admin)");
    expect(main().querySelector(".info-rows")).toBeNull();
    // Five numbers in one strip, each named (tracker #968).
    expect([...main().querySelectorAll(".stat-strip > div")].map((cell) => [cell.querySelector("dd")?.textContent, cell.querySelector("dt")?.textContent])).toEqual([
      ["3", "Sessions, on 2 days"], ["48,210", "Tokens, all time"], ["–", "Busiest day"], ["1 day", "Streak now, 2 days at the longest"], ["–", "Longest session"],
    ]);
    await show("profile", { profile: null });
    expect(main().querySelector("h3")?.textContent).toBe("Profile");
    expect(main().querySelector(".profile-handle")).toBeNull();
  });

  it("Profile with nothing to count shows a picture and a sentence, not a row of zeros (tracker #969)", async () => {
    window.ragonWindowType = "electron";
    vi.mocked(bridge.insights).mockResolvedValueOnce({ sessions: 0, days: 0, lifetimeTokens: 0, peakDay: null, currentStreak: 0, longestStreak: 0, longestSession: null });
    await show("profile", { profile: null });
    expect(main().querySelector(".stat-strip")).toBeNull();
    expect(main().querySelector(".profile-empty > svg")).not.toBeNull();
  });

  it("Profile keeps its head when there are no session files", async () => {
    window.ragonWindowType = "electron";
    vi.mocked(bridge.insights).mockResolvedValueOnce(null as never);
    await show("profile", { profile: { name: "sam", line: "sam" } });
    expect(main().querySelector("h3")?.textContent).toBe("sam");
    expect(main().textContent).toContain("No session files were found.");
  });

  it("Profile in the browser shows who is signed in and asks for no session numbers (#5921)", async () => {
    delete window.ragonWindowType;
    await show("profile", { profile: { name: "sam", line: null } });
    expect(main().querySelector("h3")?.textContent).toBe("sam");
    expect(main().querySelector(".profile-handle")).toBeNull();
    expect(main().querySelector(".stat-strip, .profile-empty")).toBeNull();
    expect(bridge.insights).not.toHaveBeenCalled();
  });

  it("the pet's looks are picture cards that still are radios", async () => {
    const props = await show("pets", { prefs: { ...DEFAULT_PREFS, petImage: "/home/you/dog.png" } as Prefs });
    const cards = [...main().querySelectorAll(".pet-look")];
    expect(cards).toHaveLength(2);
    for (const card of cards) expect(card.querySelector('input[type="radio"]') && card.querySelector(".pet-picture svg") && card.querySelector(".pet-name")).toBeTruthy();
    expect(cards[1].querySelector<HTMLInputElement>("input")?.checked).toBe(true);
    expect(cards[1].textContent).toContain("dog.png");
    act(() => cards[0].querySelector("input")!.click());
    expect(props.onChange).toHaveBeenCalledWith({ petImage: null });
  });

  it("Show the pet is a switch: on asks for the pet's window, off asks to close it (test gap #3237)", async () => {
    const off = await show("pets");
    expect(box("Show the pet")!.checked).toBe(false);
    await act(async () => box("Show the pet")!.click());
    expect(off.onChange).toHaveBeenCalledWith({ petShown: true });
    expect(off.onChange).toHaveBeenCalledTimes(1);
    const on = await show("pets", { prefs: { ...DEFAULT_PREFS, petShown: true } as Prefs });
    expect(box("Show the pet")!.checked).toBe(true);
    await act(async () => box("Show the pet")!.click());
    expect(on.onChange).toHaveBeenCalledWith({ petShown: false });
    expect(on.onChange).toHaveBeenCalledTimes(1);
  });
});

// The web relay and the IDE extension refuse `personal/read` and `status/text`, so Settings must not send what the host lacks.
describe("Settings asks only for what the host has", () => {
  const sent = async (page: SettingsPage, windowType: "electron" | "ide" | undefined) => {
    window.ragonWindowType = windowType;
    const props = await show(page);
    return { props, personal: vi.mocked(bridge.readPersonal).mock.calls.length, status: vi.mocked(bridge.statusText).mock.calls.length };
  };

  it("web: Personalization and Notifications send no desktop-only request (bug #6433)", async () => {
    const personal = await sent("personalization", undefined);
    expect(personal.personal).toBe(0);
    expect([...main().querySelectorAll("h4")].map((h) => h.textContent)).toEqual(["Memory"]);
    const notifications = await sent("notifications", undefined);
    expect(notifications.status).toBe(0);
    expect(main().querySelector("details code")?.textContent).toBe("ragon signal setup");
  });

  it.each([
    ["web", undefined],
    ["IDE", "ide"],
  ] as const)("%s does not show the desktop test notification button (bug #6433)", async (_name, windowType) => {
    await sent("notifications", windowType);
    const buttons = [...main().querySelectorAll("button")].map((button) => button.textContent);
    expect(buttons).not.toContain("Send a test notification");
  });

  it.fails("finds custom instructions only where Settings shows them (bug #7046)", async () => {
    const matches = [];
    for (const windowType of ["electron", "ide", undefined] as const) {
      window.ragonWindowType = windowType;
      await show("personalization", {}, "pt");
      const heading = desktopLabel("customInstructions", "pt");
      const showsCard = [...main().querySelectorAll("h4")].some((h) => h.textContent === heading);
      expect(showsCard).toBe(windowType === "electron");
      const search = host.querySelector<HTMLInputElement>('.settings-search input[type="search"]')!;
      for (const term of ["Custom instructions", heading, desktopLabel("personalInstructions", "pt"), "memory"]) {
        await act(async () => {
          Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(search, term);
          search.dispatchEvent(new Event("input", { bubbles: true }));
        });
        expect(search.value).toBe(term);
        const page = desktopLabel("pagePersonalization", "pt");
        const found = [...host.querySelectorAll(".settings-nav button")].some((button) => button.textContent === page);
        matches.push({ host: windowType ?? "web", term, found });
      }
    }
    expect(matches.filter(({ host, term, found }) => found !== (host === "electron" || term === "memory"))).toEqual([]);
  });

  it("the desktop app sends both", async () => {
    expect((await sent("personalization", "electron")).personal).toBe(1);
    expect((await sent("notifications", "electron")).status).toBe(1);
  });

  it("the IDE: neither page sends a request the extension refuses, and no error shows (bug #6433)", async () => {
    // What ide/vscode/src/extension.ts answers to a message it has no case for.
    vi.mocked(bridge.statusText).mockRejectedValueOnce(new Error("The Ragon panel cannot send status/text."));
    const personal = await sent("personalization", "ide");
    expect(personal.personal).toBe(0);
    const notifications = await sent("notifications", "ide");
    expect(notifications.props.notice).not.toHaveBeenCalled();
    expect(notifications.status).toBe(0);
    expect(main().querySelector(".status-text")).toBeNull();
    expect(main().querySelector("details code")?.textContent).toBe("ragon signal setup");
  });
});
