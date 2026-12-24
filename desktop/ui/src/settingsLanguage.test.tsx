// @vitest-environment happy-dom
// Every Settings page and the avatar menu in the chosen language (tracker #939): with something on every
// page to read, no text of the English list is left, and without a language the words are the English ones.
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AdminLocale } from "./i18n";
import { adminLanguageNames, loadAdminLocale } from "./i18n";
import { DesktopLanguage } from "./i18n/desktop";
import { desktopMessages } from "./i18n/desktopMessages";
import { settingsEnglish } from "./i18n/settingsMessages";
import { DEFAULT_PREFS, READABLE_FONT } from "./prefs";
import { SettingsDialog, settingsNavigation, type SettingsPage, type SettingsProps } from "./SettingsDialog";
import { AvatarMenu } from "./SidebarParts";

const { calls } = vi.hoisted(() => ({ calls: { remote: null as null | ((event: unknown) => void) } }));
vi.mock("./bridge", async (original) => {
  const docs = (name: string, more: object) => ({ name, root: `/home/you/${name}`, enabled: true, default: false, counts: { indexed: 4, chunks: 40, embedded: 40, pending: 0, failed: 0, needs_ocr_pages: 0 }, last_run: null, last_status: "ok", disk_bytes: 2048, ...more });
  return {
    ...(await original<typeof import("./bridge")>()),
    git: { available: () => true },
    host: () => "electron",
    preview: { available: () => true, clear: vi.fn(async () => {}) },
    recall: { available: () => true },
    listEditors: vi.fn(async () => [{ id: "ed", name: "ed" }]),
    quickStatus: vi.fn(async () => ({ registered: true, shortcut: "Alt+Space", problem: null })),
    memoryFiles: {
      available: () => true, save: vi.fn(),
      list: vi.fn(async () => [{ name: "memory_summary.md", about: "What every new chat starts with", text: "- x", cut: false }, { name: "MEMORY.md", about: "The index the agent searches when a task needs it", text: "- y", cut: true }]),
    },
    docs: {
      status: vi.fn(async () => ({
        runtime_missing: "0x0", collections: [
          docs("a", { enabled: false, counts: { indexed: 4, chunks: 40, embedded: 30, pending: 2, failed: 1, needs_ocr_pages: 3 }, last_run: Date.now() / 1000 - 600 }),
          docs("b", { default: true, last_run: Date.now() / 1000 - 7200 * 3 }), docs("c", { last_run: 0 }), docs("d", {}),
        ],
      })),
      add: vi.fn(), remove: vi.fn(async () => {}), reindex: vi.fn(),
    },
    worktrees: { list: vi.fn(async () => [{ root: "/w/1", branch: null, headSha: "0123456789", sourceRoot: "/", createdAt: 1 }]) },
    nodes: {
      list: vi.fn(async () => ({ thisMachine: "client", hint: null, rememberedAway: { id: "9999999999", name: "" }, nodes: [
        { id: "", name: "", model: null, contextTokens: null, state: "", coding: false, version: "", inUse: false, choice: "n1" },
        { id: "n2", name: "n2", model: "m", contextTokens: 262144, state: "", coding: true, version: "1", inUse: true, choice: "n2" },
      ] })),
      use: vi.fn(async () => "n1 does not answer"),
    },
    statusText: vi.fn(async () => null),
    remoteAwakeAvailable: vi.fn(async () => true),
    sshConnections: { update: vi.fn(), list: vi.fn(async () => [
      { alias: "h1", enabled: true, endpoint: { user: "u", hostname: "h", port: 22, proxyJump: "j" } }, { alias: "h2", enabled: false, endpoint: null }, { alias: "h3", enabled: false, endpoint: null, removed: true },
    ]) },
    readPersonal: vi.fn(async () => null),
    insights: vi.fn(async () => ({ sessions: 3, days: 2, lifetimeTokens: 48210, peakDay: { day: "2026-12-01", tokens: 9 }, currentStreak: 1, longestStreak: 2, longestSession: { minutes: 5 } })),
    chooseImage: vi.fn(async () => null),
    listenRemoteSession: (listener: (event: unknown) => void) => { calls.remote = listener; return () => {}; },
    remoteSessions: {
      status: vi.fn(async () => ({ status: "connected", environmentId: "e" })), clients: vi.fn(async () => ({ data: [{ clientId: "c1", displayName: "c1" }], nextCursor: null })),
      pair: vi.fn(async () => ({ manualPairingCode: "1234", expiresAt: 9999999999 })), pairStatus: vi.fn(async () => ({ claimed: false })), access: vi.fn(), revoke: vi.fn(),
      controllerStatus: vi.fn(async () => true), devices: vi.fn(async () => []), claim: vi.fn(), open: vi.fn(), resume: vi.fn(), close: vi.fn(async () => {}), send: vi.fn(),
    },
  };
});
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
beforeEach(async () => {
  await loadAdminLocale("pt");
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  HTMLDialogElement.prototype.showModal ??= () => {};
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const settle = () => act(async () => { await new Promise((done) => setTimeout(done, 0)); });
const show = async (locale: AdminLocale | null, element: ReactNode) => {
  await act(async () => root.render(<DesktopLanguage.Provider value={locale}>{element}</DesktopLanguage.Provider>));
  await settle();
};
const hook = (key: string, trustStatus: string, more: object = {}) => ({ key, trustStatus, currentHash: "h", eventName: "stop", matcher: null, handlerType: "command", command: key, pluginId: null, sourcePath: "/h", enabled: true, isManaged: false, ...more });
const client = { request: vi.fn(async (method: string) => {
  if (method === "hooks/list") return { data: [{ hooks: [hook("k1", "untrusted"), hook("k2", "modified"), hook("k3", "trusted", { enabled: false, pluginId: "p1" }), hook("k4", "managed", { isManaged: true })] }] };
  if (method === "externalAgentConfig/detect") return { items: ["AGENTS_MD", "CONFIG", "SKILLS", "PLUGINS", "MCP_SERVER_CONFIG", "SUBAGENTS", "HOOKS", "COMMANDS", "MEMORY", "SESSIONS"].map((itemType, n) => ({ itemType, cwd: n % 2 ? "/p1" : null, description: "0" })) };
  if (method === "externalAgentConfig/import/readHistories") return { data: [{ importId: "1", completedAtMs: 1, successes: [1, 2], failures: [{ message: "0" }] }, { importId: "2", completedAtMs: 1, successes: [1], failures: [] }] };
  return { data: [], marketplaces: [], items: [] };
}) } as never;

function dialog(page: SettingsPage, extra: Partial<SettingsProps> = {}) {
  const props: SettingsProps = {
    page, setPage: vi.fn(), onChange: vi.fn(), onClose: vi.fn(), reviewSettings: true,
    prefs: { ...DEFAULT_PREFS, quickEntry: true, previewSites: { "a.b": "allow" }, dictationWords: ["x", "y"], appearance: { fontUi: "z" } },
    worktrees: { root: null, autoCleanup: true, keep: 15, acrossRepos: false } as SettingsProps["worktrees"], onWorktree: vi.fn(), projectFolders: ["/p1"],
    listArchived: async () => [{ id: "t", name: "", preview: "", cwd: "/p1", updatedAt: 1 } as never], unarchive: async () => {}, notice: vi.fn(),
    removedProjects: [{ id: "r", name: "r1", roots: [] } as never],
    readConfig: vi.fn(async () => ({ features: { memories: true } })), writeConfig: vi.fn(async () => {}),
    memoryStatus: async () => ({ v2ConsolidatedThreads: 7, v2Ready: false }), resetMemories: async () => {},
    customize: { client, listen: () => () => {}, cwd: "/p1", airgapped: false },
    ...extra,
  };
  return <SettingsDialog {...props} />;
}

/** Everything a person reads or hears on the page. */
function words(): string[] {
  const found: string[] = [];
  const walk = (node: Node) => {
    if (node.nodeType === 3 && node.textContent?.trim()) found.push(node.textContent.trim());
    if (node instanceof Element) {
      if (node.tagName === "CODE" || node.tagName === "PRE" || node.tagName === "KBD") return;
      for (const name of ["aria-label", "title", "placeholder"]) if (node.getAttribute(name)) found.push(node.getAttribute(name)!);
    }
    node.childNodes.forEach(walk);
  };
  walk(document.body);
  return found;
}

const click = async (name: string) => {
  const button = [...document.querySelectorAll<HTMLButtonElement>("button")].find((entry) => entry.textContent === name || entry.getAttribute("aria-label") === name);
  expect(button, name).toBeDefined();
  await act(async () => button!.click());
  await settle();
};

type Words = typeof desktopMessages.en;
/** The pages, each with what it also shows after a click or in another state. */
const views: [name: string, page: SettingsPage, extra?: Partial<SettingsProps>, then?: (say: Words) => Promise<void>][] = [
  ...settingsNavigation("", true, null, true).flatMap(({ pages }) => pages.map((page) => [page.id, page.id] as [string, SettingsPage])),
  ["appearance in the dark", "appearance", { prefs: { ...DEFAULT_PREFS, theme: "dark", appearance: { fontUi: READABLE_FONT } } }],
  ["general without a tray", "general", { prefs: { ...DEFAULT_PREFS } }],
  ["voice with one word", "voice", { prefs: { ...DEFAULT_PREFS, dictationWords: ["x"] } }, (say) => click(say.manageWords)],
  ["voice without a word", "voice", { prefs: { ...DEFAULT_PREFS } }],
  ["the personal instructions", "personalization", { memoryStatus: async () => ({ v2ConsolidatedThreads: 1, v2Ready: true }) }, (say) => click(say.editPersonal)],
  ["nothing archived", "archived", { listArchived: async () => [] }],
  ["no site yet", "browser", { prefs: { ...DEFAULT_PREFS } }],
  ["the panes of Connections", "connections", { connection: { pane: "computer" } as never }],
  ["adding a host", "connections", { connection: { pane: "ssh", addAlias: "h9" } as never }],
  ["a node chosen", "connections", {}, (say) => click(say.useNode)],
  ["a pairing code", "connections", {}, (say) => click(say.getPairingCode)],
  ["no device online", "connections", {}, async (say) => { await click(say.showPairedDevices); act(() => calls.remote!({ closed: true })); }],
  ["no agent's server", "hooks", { customize: null }],
];

/** Names of things, the test's own data, and the words that are the same in Portuguese. */
const SAME = /^(Git|Hooks|Mini|Plugins( .*)?|.*Alias|SSH|Inter|JetBrains Mono|Atkinson Hyperlegible|MEMORY\.md|memory_summary\.md|example\.com|fetcher\/client\.py|ConnectionError|Ragon(\n[\s\S]*)?|· Ragon 1|ed|terminal|plugin p1|\/home\/you\/.*|1\/1\/1970.*)$/;

describe("Settings in the chosen language", () => {
  it("has the pages' texts in that language, so that the pages below prove something", () => {
    const keys = Object.keys(settingsEnglish) as (keyof typeof settingsEnglish)[];
    expect(keys.filter((key) => desktopMessages.pt[key] === settingsEnglish[key]).sort()).toEqual(["fromPlugin", "importPlugins", "pageGit", "pageHooks", "sizeMini", "sshAlias"]);
  });

  it.each(views)("%s has no text of the English list left", async (_name, page, extra, then) => {
    const read = async (locale: AdminLocale) => {
      const language = { locale, choice: locale };
      await show(locale, <div key={locale}>{dialog(page, { language, ...extra })}</div>);
      await then?.(desktopMessages[locale]);
      return words();
    };
    const languages = new Set<string>(Object.values(adminLanguageNames));
    const english = new Set(await read("en"));
    const portuguese = await read("pt");
    expect(portuguese.length).toBeGreaterThan(20);
    // Read twice: what stayed as it was is a name, or a text nobody put into the lists.
    expect(portuguese.filter((text) => english.has(text) && /[A-Za-z]{2}/.test(text) && !SAME.test(text) && !languages.has(text))).toEqual([]);
    expect(portuguese.filter((text) => /\{\w+\}/.test(text))).toEqual([]);
  });

  it("asks in that language before something is deleted or dropped", async () => {
    const ask = vi.fn((_text?: string) => false);
    window.confirm = ask;
    const pt = desktopMessages.pt;
    await show("pt", dialog("documents"));
    const [first, second] = [...document.querySelectorAll<HTMLButtonElement>(".documents .danger-button")];
    act(() => { first.click(); second.click(); });
    await show("pt", dialog("personalization"));
    await click(pt.deleteMemories);
    expect(ask.mock.calls.map(([text]) => text)).toEqual([pt.removeFolderAsk.replace("{folder}", "/home/you/a"), pt.removeDefaultFolderAsk.replace("{folder}", "/home/you/b"), pt.deleteMemoriesAsk]);
  });

  it("finds a page by its name in that language and by its English words", () => {
    const find = (query: string) => settingsNavigation(query, true, "pt").flatMap(({ pages }) => pages.map((page) => page.id));
    expect(find(desktopMessages.pt.pageArchived)).toEqual(["archived"]);
    expect(find("auto-delete")).toEqual(["worktrees"]);
  });
});

it("the avatar menu speaks the chosen language, and keeps its own English", async () => {
  const run = vi.fn();
  const menu = <AvatarMenu initial="R" name="r1" line={null} label="r2" settingsKey="" shortcutsKey="" onSettings={run} onShortcuts={run} onWhatsNew={run} onGuide={run} onLogOut={run} />;
  const read = async (locale: AdminLocale | null) => {
    await show(locale, <div key={locale}>{menu}</div>);
    await act(async () => host.querySelector<HTMLButtonElement>(".avatar-button")!.click());
    await act(async () => host.querySelector<HTMLButtonElement>('[role="menuitem"][aria-haspopup]')!.click());
    return [...host.querySelectorAll('[role="menuitem"]')].map((item) => item.textContent).slice(1);
  };
  expect(await read(null)).toEqual(["Help", "What's new", "Keyboard shortcuts", "User guide", "Log out"]);
  const { menuHelp, whatsNew, keyboardShortcuts, userGuide, logOut } = desktopMessages.pt;
  expect(await read("pt")).toEqual([menuHelp, whatsNew, keyboardShortcuts, userGuide, logOut]);
});
