// @vitest-environment happy-dom
// Every Settings page and the avatar menu in the chosen language (tracker #939): with something on every
// page to read, no text of the English list is left, and without a language the words are the English ones.
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { readSettingsLines } from "../../electron/e2e/settings-language";
import * as bridge from "./bridge";
import type { AdminLocale } from "./i18n";
import { adminLanguageNames, formatNumber, loadAdminLocale } from "./i18n";
import { DesktopLanguage } from "./i18n/desktop";
import { desktopMessages } from "./i18n/desktopMessages";
import { settingsEnglish } from "./i18n/settingsMessages";
import { DEFAULT_PREFS, READABLE_FONT } from "./prefs";
import { SettingsDialog, settingsNavigation, type SettingsPage, type SettingsProps } from "./SettingsDialog";
import { AvatarMenu, SearchPalette } from "./SidebarParts";

const { calls } = vi.hoisted(() => ({ calls: { remote: null as null | ((event: unknown) => void) } }));
vi.mock("./bridge", async (original) => {
  const docs = (name: string, more: object) => ({ name, root: `/home/you/${name}`, enabled: true, default: false, counts: { indexed: 4, chunks: 40, embedded: 40, pending: 0, failed: 0, needs_ocr_pages: 0 }, last_run: null, last_status: "ok", disk_bytes: 2048, ...more });
  return {
    ...(await original<typeof import("./bridge")>()),
    git: { available: () => true },
    host: vi.fn(() => "electron"),
    preview: { available: () => true, clear: vi.fn(async () => {}) },
    recall: { available: () => true },
    listEditors: vi.fn(async () => [{ id: "ed", name: "ed" }]),
    quickStatus: vi.fn(async () => ({ on: true, registered: true, shortcut: "Alt+Space", problem: null, code: null })),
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
  ["a pairing code", "connections", {}, (say) => click(say.getPairingCode)],
  ["no device online", "connections", {}, async (say) => { await click(say.showPairedDevices); act(() => calls.remote!({ closed: true })); }],
  ["no agent's server", "hooks", { customize: null }],
];

/** What Quick Entry says when its shortcut does not work: the app's own English, and the code of it. */
const quickProblems: [code: "keys" | "wayland" | "taken", problem: string][] = [
  ["keys", "K cannot be a system-wide shortcut: use Ctrl, Alt or Super with a letter, a digit, a function key or Space."],
  ["wayland", "On a Wayland session an app cannot take a system-wide shortcut: bind `xdg-open ragon://quick` to a key in your desktop's keyboard settings instead."],
  ["taken", "Alt+K is taken by another app or by the desktop: choose another."],
];
const nodeStates = { thisMachine: "client" as const, rememberedAway: null,
  hint: "Hint: Wi-Fi power saving is on for w0 (home), and it loses most of the multicast a node is found by. Turn it off: sudo iw dev w0 set power_save off",
  nodes: ["loading", "ready", "stopped"].map((state, index) => ({ id: state, name: `n${index}`, model: null, contextTokens: null, state, coding: true, version: "", inUse: index === 0, otherCluster: index === 2, choice: `n${index}` })) };
/** What the launcher's status commands print, as electron/src/nodes.ts puts it together. */
const printed = {
  messengers: ["ragon chat status", "Bridge: running", "Telegram: on (less private), 0 paired user(s); pair one with `ragon pair telegram`", "Matrix: off (`ragon-admin matrix start`)",
    "Discord: on (least private), gateway stopped: the bot token was refused, 2 paired user(s), 7 connection(s) in the last 24 hours", "WeChat: off (`ragon chat wechat setup`)", "WeCom: off (`ragon chat wecom setup`)",
    "", "ragon signal status", "Ragon over Signal: running", "  mode:              linked", "  owner paired:      no (`ragon signal setup` shows a code to send)", "  ragon web:          not answering", "  air gap:           off",
    "  last message:      4 min ago", "  strangers ignored: 3", "  versions:          bridge 0.9.12, signal-cli 0.13"].join("\n"),
  devices: ["ragon web devices", "a1b2  my phone  phone bridge, control, paired 3 days ago, last used just now", "c3d4  tablet  watch, paired 2 h ago, last used 5 min ago"].join("\n"),
};

/** Names of things, the test's own data, and the words that are the same in Portuguese. */
const SAME = /^(Git|Hooks|Mini|Plugins( .*)?|.*Alias|SSH|Inter|JetBrains Mono|Atkinson Hyperlegible|MEMORY\.md|memory_summary\.md|example\.com|fetcher\/client\.py|ConnectionError|Ragon(\n[\s\S]*)?|· Ragon 1|ed|terminal|plugin p1|\/home\/you\/.*)$/;

describe("Settings in the chosen language", () => {
  it("has the pages' texts in that language, so that the pages below prove something", () => {
    const keys = Object.keys(settingsEnglish) as (keyof typeof settingsEnglish)[];
    expect(keys.filter((key) => desktopMessages.pt[key] === settingsEnglish[key]).sort()).toEqual(["fromPlugin", "importPlugins", "pageGit", "pageHooks", "sizeMini", "sshAlias"]);
  });

  /** Reads the page in English and in Portuguese: what stayed as it was is a name, or a text nobody put into the lists. */
  const noEnglishLeft = async (page: SettingsPage, extra?: Partial<SettingsProps>, then?: (say: Words) => Promise<void>) => {
    const read = async (locale: AdminLocale) => {
      const language = { locale, choice: locale };
      await show(locale, <div key={locale}>{dialog(page, { language, ...extra })}</div>);
      await then?.(desktopMessages[locale]);
      return words();
    };
    const languages = new Set<string>(Object.values(adminLanguageNames));
    const english = await read("en");
    const portuguese = await read("pt");
    expect(portuguese.length).toBeGreaterThan(20);
    expect(portuguese.filter((text) => english.includes(text) && /[A-Za-z]{2}/.test(text) && !SAME.test(text) && !languages.has(text))).toEqual([]);
    expect(portuguese.filter((text) => /\{\w+\}/.test(text))).toEqual([]);
    return english;
  };

  it.each(views)("%s has no text of the English list left", async (_name, page, extra, then) => {
    await noEnglishLeft(page, extra, then);
  });

  // The machine's language and time zone do not decide it: a hosted Windows machine reads 12/31/1969 here.
  it("dates of an archived chat and of an earlier import are written in that language", async () => {
    for (const locale of ["en", "pt"] as const) {
      const language = { locale, choice: locale };
      await show(locale, <div key={`archived ${locale}`}>{dialog("archived", { language })}</div>);
      expect(document.body.textContent).toContain(`· ${new Date(1000).toLocaleDateString(locale)}`);
      await show(locale, <div key={`import ${locale}`}>{dialog("import", { language })}</div>);
      expect(document.querySelector(".import-history time")?.getAttribute("title")).toBe(new Date(1).toLocaleString(locale));
    }
  });

  it.each(quickProblems)("the Quick Entry problem '%s' is said in that language", async (code, problem) => {
    const quickStatus = vi.mocked(bridge.quickStatus);
    let read = quickStatus.mock.settledResults.length;
    quickStatus.mockResolvedValue({ on: true, registered: false, shortcut: code === "keys" ? "K" : "Alt+K", problem, code });
    try {
      // Each locale remounts the page and makes its own request.
      const asked = () => act(async () => {
        await vi.waitFor(() => expect(quickStatus.mock.settledResults[read]?.type).toBe("fulfilled"), { timeout: 10_000 });
        read += 1;
      });
      expect(await noEnglishLeft("general", { prefs: { ...DEFAULT_PREFS, quickEntry: true } }, asked)).toContain(problem);
    } finally {
      vi.mocked(bridge.quickStatus).mockResolvedValue({ on: true, registered: true, shortcut: "Alt+Space", problem: null, code: null });
    }
  }, 25_000);

  it("a node's state and the hint about the network are said in that language", async () => {
    const before = await bridge.nodes.list();
    vi.mocked(bridge.nodes.list).mockResolvedValue(nodeStates);
    try {
      expect(await noEnglishLeft("connections")).toEqual(expect.arrayContaining(["loading", "ready", "stopped", nodeStates.hint]));
    } finally {
      vi.mocked(bridge.nodes.list).mockResolvedValue(before);
    }
  });

  it("collects Settings translations without the launcher warning (bug #5107)", async () => {
    // The packaged window test reads Settings through the same helper.
    const spec = import.meta.glob<string>("../../electron/e2e/real-app.e2e.ts", { query: "?raw", import: "default", eager: true });
    expect(Object.values(spec)[0]).toContain(".evaluate(readSettingsLines)");
    const warning = "WARNING: proceeding, even though we could not create PATH aliases";
    vi.mocked(bridge.statusText).mockResolvedValue(warning);
    try {
      await show("en", dialog("notifications"));
      const view = host.querySelector<HTMLElement>(".settings-view")!;
      expect(view.querySelector(".status-text")?.textContent).toBe(warning);
      const english = readSettingsLines(view);

      await show("pt", dialog("notifications"));
      const translated = host.querySelector<HTMLElement>(".settings-view")!;
      expect(translated.querySelector(".status-text")?.textContent).toBe(warning);
      expect(readSettingsLines(translated)).toContain("Notificações");
      expect(english).not.toContain(warning);
      expect(readSettingsLines(translated)).not.toContain(warning);
      expect(translated.querySelector(".status-text")?.textContent).toBe(warning);
    } finally {
      vi.mocked(bridge.statusText).mockImplementation(async () => null as never);
    }
  });

  it.each([["messengers", "notifications"], ["devices", "connections"]] as const)("the status of the %s is said in that language", async (kind, page) => {
    vi.mocked(bridge.statusText).mockImplementation(async (asked) => printed[asked]);
    const read = async (locale: AdminLocale | null) => {
      await show(locale, <div key={locale}>{dialog(page)}</div>);
      return [...host.querySelectorAll(".status-text")].map((block) => block.textContent!).find((text) => text.startsWith(printed[kind].split("\n")[0]))!;
    };
    try {
      // Without a language, and in English, it is what the commands printed, to the letter.
      expect(await read(null)).toBe(printed[kind]);
      expect(await read("en")).toBe(printed[kind]);
      const [english, portuguese] = [printed[kind].split("\n"), (await read("pt")).split("\n")];
      expect(portuguese).toHaveLength(english.length);
      expect(portuguese.filter((line, index) => line === english[index] && line !== "" && !line.startsWith("ragon "))).toEqual([]);
    } finally {
      vi.mocked(bridge.statusText).mockImplementation(async () => null as never);
    }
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

/** The names a page shows: its headings, its cards and its settings, without the test's own data. */
const NOT_A_NAME = /^(MEMORY\.md|memory_summary\.md|a\.b|p1|k[1-4]|Em 01234567)$/;
/** What a name says of this machine or of one project: a key, a folder. */
const PLACE = / (?:para (?:todos os projetos|p1)|com Ctrl\+Alt\+Space)$/;
const shownNames = () => [...document.querySelectorAll(".settings-page :is(h3, h4, .setting-card-title, .setting-title)")]
  .map((node) => [...node.childNodes].filter((child) => child.nodeType === 3).map((child) => child.textContent).join("").trim().replace(PLACE, ""))
  .filter((name) => name && !NOT_A_NAME.test(name));

it.each(views)("%s is found by every name it shows in the chosen language (bug #5785)", async (_name, page, extra, then) => {
  await show("pt", dialog(page, { language: { locale: "pt", choice: "pt" }, ...extra }));
  await then?.(desktopMessages.pt);
  const names = shownNames();
  if (extra?.customize !== null) expect(names).not.toEqual([]);
  const finds = (query: string) => settingsNavigation(query, true, "pt", true).some(({ pages }) => pages.some(({ id }) => id === page));
  expect(names.filter((name) => !finds(name))).toEqual([]);
});

it("finds a setting by its name in every language, and by its English name (bug #5785)", async () => {
  for (const locale of Object.keys(desktopMessages) as AdminLocale[]) {
    await loadAdminLocale(locale);
    const find = (query: string) => settingsNavigation(query, true, locale).flatMap(({ pages }) => pages.map(({ id }) => id));
    for (const query of [desktopMessages[locale].accent, "Accent"]) expect(find(query), `${locale} ${query}`).toContain("appearance");
    expect(find(desktopMessages[locale].branchPrefix), locale).toContain("git");
  }
}, 15_000);

it("finds Appearance by the displayed language control (bug #5785)", async () => {
  await loadAdminLocale("de");
  const find = (query: string) => settingsNavigation(query, true, "de").flatMap(({ pages }) => pages.map(({ id }) => id));
  expect(find("auto-delete")).toEqual(["worktrees"]);
  await show("de", dialog("appearance", { language: { locale: "de", choice: "de" } }));
  const search = host.querySelector<HTMLInputElement>(".settings-search input")!;
  const selection = () => host.querySelector('.settings-nav [aria-current="page"]');
  const appearance = selection();
  expect(appearance).not.toBeNull();
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!
      .set!.call(search, "Sprache");
    search.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(search.value).toBe("Sprache");
  expect(selection()).toBe(appearance);
});

it("opens Settings from a translated chat palette query (bug #5785)", async () => {
  await loadAdminLocale("de");
  const open = vi.fn();
  const onQuery = vi.fn();
  await show("de", <SearchPalette chats={[]} found={[]} actions={[]} onQuery={onQuery} onOpenChat={vi.fn()} onSettings={open} onClose={vi.fn()} />);
  const input = host.querySelector<HTMLInputElement>(".palette-field input")!;
  const search = (value: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await search("Settings");
  expect(host.querySelector(".palette-option")).not.toBeNull();
  await search("Einstellungen");
  expect(onQuery).toHaveBeenLastCalledWith("Einstellungen");
  const result = host.querySelector<HTMLButtonElement>(".palette-option");
  expect(result?.textContent).toBe("Einstellungen");
  await act(async () => result!.click());
  expect(open).toHaveBeenCalledOnce();
});

it("formats Profile counts in the chosen language (bug #5786)", async () => {
  const tokens = 48210;
  const locale = tokens.toLocaleString() === tokens.toLocaleString("de") ? "en" : "de";
  await show(locale, dialog("profile"));
  const values = [...host.querySelectorAll(".stat-strip dd")].map((node) => node.textContent);
  expect(values).toContain(tokens.toLocaleString(locale));
});

/** A language that writes thousands in another way than this machine does. */
const otherway = (n: number): AdminLocale => (n.toLocaleString() === n.toLocaleString("de") ? "en" : "de");

it("formats a node's context and the dictionary's words in the chosen language (bug #5786)", async () => {
  const locale = otherway(262144);
  await loadAdminLocale(locale);
  await show(locale, dialog("connections"));
  expect(host.querySelector(".node.in-use")?.textContent).toContain((262144).toLocaleString(locale));
  await show(locale, dialog("voice", { prefs: { ...DEFAULT_PREFS, dictationWords: Array.from({ length: 1234 }, (_, n) => `w${n}`) } }));
  expect(host.textContent).toContain((1234).toLocaleString(locale));
});

it("formats the context window of the chat's status in the chosen language (bug #5786)", async () => {
  const locale = otherway(262144);
  await loadAdminLocale(locale);
  const { StatusInfo } = await import("./App");
  await show(locale, <StatusInfo model="m" effort={null} profile="p" cwd={null} airgap={null} advisor={{ state: "off", text: "" }} usage={{ percent: 5, used: 12345, window: 262144 } as never} threadId={null} followUp="queue" />);
  expect(host.textContent).toContain((12345).toLocaleString(locale));
  expect(host.textContent).toContain((262144).toLocaleString(locale));
});

it("writes Arabic numbers with the website's digits (bug #5786)", async () => {
  await loadAdminLocale("ar");
  const { StatusInfo } = await import("./App");
  // A system whose Arabic has its own digits.
  const own = Number.prototype.toLocaleString;
  const system = vi.spyOn(Number.prototype, "toLocaleString").mockImplementation(function (this: number, ...args: Parameters<typeof own>) {
    return args[0] === "ar" ? own.call(this, "ar-u-nu-arab") : own.apply(this, args);
  });
  try {
    const shows = async (element: ReactNode, ...numbers: number[]) => {
      await show("ar", element);
      for (const n of numbers) expect(host.textContent).toContain(formatNumber("ar", n));
    };
    await shows(<div key="profile">{dialog("profile")}</div>, 48210);
    await shows(<div key="connections">{dialog("connections")}</div>, 262144);
    await shows(<div key="voice">{dialog("voice", { prefs: { ...DEFAULT_PREFS, dictationWords: Array.from({ length: 1234 }, (_, n) => `w${n}`) } })}</div>, 1234);
    await shows(<StatusInfo model="m" effort={null} profile="p" cwd={null} airgap={null} advisor={{ state: "off", text: "" }} usage={{ percent: 5, used: 12345, window: 262144 } as never} threadId={null} followUp="queue" />, 12345, 262144);
  } finally {
    system.mockRestore();
  }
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

describe("the pet's card (#2202)", () => {
  it("opens Settings > General, where Quick Entry is set up, from Customize", async () => {
    const setPage = vi.fn();
    await show(null, dialog("pets", { setPage }));
    await act(async () => host.querySelector<HTMLButtonElement>(".pet-preview-customize")!.click());
    expect(setPage).toHaveBeenCalledWith("general");
  });
});


it("offers sleep prevention only where the app can keep the machine awake (#6460)", async () => {
  await show(null, dialog("general"));
  expect(host.textContent).toContain("Prevent sleep while running");

  vi.mocked(bridge.host).mockReturnValue("web");
  try {
    await show(null, dialog("general"));
    expect(host.textContent).not.toContain("Prevent sleep while running");
    expect(host.textContent).not.toContain("Keeps the machine from sleeping while a turn runs.");
  } finally {
    vi.mocked(bridge.host).mockReturnValue("electron");
  }
});
