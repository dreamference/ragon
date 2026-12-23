import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { afterEach, beforeAll, describe, expect, it } from "vitest";
import english from "../../i18n/en.json";
import { formatMessage } from "../i18n/format";
import {
  adminLanguageNames, adminLocales, dateTag, formatDateTime, isolated, loadAdminLocale, msg, resolveAdminLocale, setAdminLocale, storeAdminLanguage, storedAdminLanguage, translate,
  type AdminLocale,
} from "../i18n";
import { AdminLayout, AdminPage } from "./AdminShell";
import { LanguageSettings } from "./LanguageSettings";
import { areas, en, type Area } from "./english";
import { dashboardText } from "./pages/dashboard/dashboardText";
import { usageText } from "./pages/usage/text";
import { toCsv } from "./pages/usage/usage";
import { mockPrimary, type Session } from "./transport";

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };
const noop = () => {};
const rows = import.meta.glob<Record<string, string>>("../../i18n/*.json", { eager: true, import: "default" });
const row = (locale: AdminLocale) => rows[`../../i18n/${locale}.json`];

beforeAll(() => Promise.all(adminLocales.map(loadAdminLocale)).then(() => undefined));
afterEach(() => setAdminLocale("en"));

function visible(html: string): string {
  return html.replace(/<(script|style)[\s\S]*?<\/\1>/g, " ").replace(/<[^>]+>/g, " ")
    .replace(/&amp;/g, "&").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, "\"").replace(/&#x27;/g, "'")
    .replace(/\s+/g, " ");
}

function attributes(html: string): string {
  return Array.from(html.matchAll(/\s(?:aria-label|title|placeholder|alt)="([^"]*)"/g), match => match[1]).join(" | ");
}

describe("Admin in the reader's language", () => {
  it.each([
    ["ar", "rtl"],
    ["ja", "ltr"],
  ] as const)("renders the %s shell with its own labels and direction", (locale, dir) => {
    setAdminLocale(locale);
    const html = render(h(AdminLayout, { session: admin, modes: null, transport: mockPrimary(), phone: false }));
    const lang = locale === "ar" ? "ar" : "ja";
    expect(html).toContain(`class="admin-shell" lang="${lang}"${dir === "rtl" ? ' dir="rtl"' : ""}`);
    for (const key of ["admin.area.dashboard", "admin.area.accounts", "admin.area.audit", "admin.nodePicker"] as const) {
      expect(row(locale)[key], key).toBeTruthy();
      expect(row(locale)[key]).not.toBe(english[key]);
      expect(visible(html)).toContain(row(locale)[key]);
    }
    for (const label of ["Dashboard", "Accounts", "Keys and certificates", "Target node"]) {
      expect(visible(html)).not.toContain(label);
    }
    expect(visible(html)).toContain(areas.storage);
    expect(areas.storage).toBe(row(locale)["admin.shell.areas.storage"]);
  });

  // A page that leaks English shows a run of Latin words in Japanese. Allowed: product and model names, the
  // sample data, each language's own name, commands, and an option whose label is its machine value (a CLI flag value).
  const names = new Set(["Ragon", "app-server", "Primary", "Member", "Node", "Night", "Shift", "SWE-bench", "NVIDIA",
    "GB10", "Linux", "Matrix", "cpp", "rust", "java", "ruby", "php", "txt", "multilingual", "Claude", "Code", "Telegram", "Discord", "Signal", "SearXNG", "Forge", "Labs", "UTC", "ana",
    ...Object.values(adminLanguageNames).flatMap(name => name.split(" "))]);
  const allowedWord = (word: string) => names.has(word) || /^(sample[-\w]*|Qwen[\w.-]*|ragon(-admin)?|\d+)$/.test(word);
  const withoutValueOptions = (html: string) => html.replace(/<option value="([^"]*)"[^>]*>\1<\/option>/g, " ");
  it.each(Object.keys(areas) as Area[])("shows no English sentence on the %s page in Japanese", area => {
    setAdminLocale("ja");
    const transport = mockPrimary();
    const node = transport.nodes[0];
    const html = withoutValueOptions(render(h(AdminPage, { area, node, session: admin, transport, openJob: noop, developerEnabled: true })));
    const text = `${visible(html)} | ${attributes(html)}`;
    const runs = Array.from(text.matchAll(/[A-Za-z][A-Za-z'’-]{2,}(?: [A-Za-z][A-Za-z'’-]{2,})+/g), match => match[0])
      .filter(run => !/^ragon(-admin)? /.test(run) && run !== "cargo test" && !run.split(" ").every(allowedWord));
    expect(runs).toEqual([]);
  });

  it("formats counts with each language's plural forms", () => {
    const message = "{count, plural, one {# node} other {# nodes}}";
    expect(msg(message, { count: 1 })).toBe("1 node");
    expect(msg(message, { count: 1234 })).toBe("1,234 nodes");
    const arabic = "{n, plural, zero {لا شيء} one {واحد} two {اثنان} few {# قليلة} many {# كثيرة} other {# أخرى}}";
    // Messages written in the language itself: its own plural rules apply (msg() uses them for a translated row).
    expect([0, 1, 2, 3, 11, 100].map(n => formatMessage(arabic, { n }, "ar", false)))
      .toEqual(["لا شيء", "واحد", "اثنان", "3 قليلة", "11 كثيرة", "100 أخرى"]);
    const russian = "{n, plural, one {# узел} few {# узла} many {# узлов} other {# узла}}";
    expect([1, 3, 5, 21].map(n => formatMessage(russian, { n }, "ru", false))).toEqual(["1 узел", "3 узла", "5 узлов", "21 узел"]);
    expect(msg("{n} of {m}", { n: 1234567, m: 2 }, "de")).toBe("1.234.567 of 2");
    expect(msg("{n} of {m}", { n: 1234567, m: 2 }, "hi")).toBe("12,34,567 of 2");
  });

  it("isolates names inside right-to-left sentences, never in English", () => {
    expect(msg("Type {node} to confirm.", { node: "node-02" })).toBe("Type node-02 to confirm.");
    const arabic = msg("Type {node} to confirm.", { node: "node-02" }, "ar");
    expect(arabic).toContain("\u2068node-02\u2069");
    expect(arabic).not.toContain("Type");
  });

  it("keeps a value and its unit left to right inside right-to-left pages", () => {
    expect(msg("{used} / {total} GB", { used: 84, total: 128 })).toBe("84 / 128 GB");
    expect(msg("{used} / {total} GB", { used: 84, total: 128 }, "ar")).toBe("\u206684 / 128 GB\u2069");
    expect(msg("Type {node} to confirm.", { node: "n" }, "ar").startsWith("\u2066")).toBe(false);
    expect(isolated("0.9.0-dev.62", "ar")).toBe("\u20680.9.0-dev.62\u2069");
    expect(isolated("0.9.0-dev.62", "en")).toBe("0.9.0-dev.62");
  });

  it("shows dates in the language and in UTC", () => {
    const moment = Date.UTC(2026, 11, 16, 9, 5);
    expect(formatDateTime(moment, {}, "en")).toBe("Dec 16, 2026, 9:05 AM");
    expect(formatDateTime(moment, {}, "ja")).toBe("2026/12/16 9:05");
    expect(formatDateTime(moment, {}, "de")).toBe("16.12.2026, 09:05");
    expect(formatDateTime(moment, {}, "ar")).toMatch(/2026/);
  });

  it("shows the node's backup time in the reader's date format, keeping ISO in English", () => {
    expect(dashboardText.backupValue("ok", "2026-12-16T09:05:00Z")).toBe("ok (2026-12-16T09:05:00Z)");
    setAdminLocale("ja");
    const japanese = dashboardText.backupValue("ok", "2026-12-16T09:05:00Z");
    expect(japanese).toContain("2026/12/16 9:05 UTC");
    expect(japanese).not.toContain("T09");
  });

  it("prefers the explicit choice, then the browser's languages, then English", () => {
    const store = new Map<string, string>();
    const local = { getItem: (key: string) => store.get(key) ?? null, setItem: (key: string, value: string) => void store.set(key, value),
      removeItem: (key: string) => void store.delete(key) };
    Object.defineProperty(globalThis, "localStorage", { value: local, configurable: true });
    try {
      expect(resolveAdminLocale({ languages: ["ja-JP"] })).toBe("ja");
      storeAdminLanguage("ar");
      expect(resolveAdminLocale({ languages: ["ja-JP"] })).toBe("ar");
      storeAdminLanguage(null);
      expect(resolveAdminLocale({ languages: ["it-IT"] })).toBe("en");
      store.set("ragon.language", "xx");
      expect(resolveAdminLocale({ languages: ["de"] })).toBe("de");
    } finally {
      Reflect.deleteProperty(globalThis, "localStorage");
    }
  });

  it("offers all 20 languages in Admin Settings, each named in its own language", () => {
    setAdminLocale("ja");
    const html = render(h(LanguageSettings, { reload: noop }));
    expect(html.match(/<option /g)).toHaveLength(adminLocales.length + 1);
    expect(html).toContain('<option value="ar" lang="ar" dir="rtl">العربية</option>');
    expect(html).toContain(row("ja")["admin.shell.en.language"]);
  });

  it("translates every text a module reads by its English source", () => {
    setAdminLocale("ja");
    expect(en.cancel).toBe(row("ja")["admin.cancel"]);
    expect(translate("Not an Admin text")).toBe("Not an Admin text");
    expect(en.page(areas.server, "node-02")).toBe(msg("{area} on {node}", { area: areas.server, node: "node-02" }));
  });

  it("keeps isolate marks out of exported CSV in Arabic", () => {
    setAdminLocale("ar");
    const t = usageText;
    const csv = toCsv([], { key: t.key, devices: t.devices, sessions: t.sessions, tokens: t.tokens, keys: t.keys });
    expect(csv).toContain(row("ar")["admin.usage.usageText.key"]);
    expect(csv).not.toMatch(/[\u2066-\u2069]/u);
  });

  it("dates fall back to the region's English form only where the engine has no month names", () => {
    expect(dateTag("ha", () => "M12")).toBe("en-NG");
    expect(dateTag("ha", () => "Dis")).toBe("ha");
    expect(dateTag("ja", () => "M12")).toBe("ja");
    expect(dateTag("ar", () => "M12")).toBe("ar-u-nu-latn");
  });

  it("keeps Admin and the public pages on one choice when only the cookie or only local storage survives", () => {
    const store = new Map<string, string>();
    let jar = "";
    const local = { getItem: (key: string) => store.get(key) ?? null, setItem: (key: string, value: string) => void store.set(key, value),
      removeItem: (key: string) => void store.delete(key) };
    const page = { get cookie() { return jar; }, set cookie(line: string) {
      const [pair] = line.split(";");
      jar = [...jar.split(/;\s*/).filter(item => item && !item.startsWith("ragon_language=")), ...(line.includes("Max-Age=0") ? [] : [pair])].join("; ");
    } };
    Object.defineProperty(globalThis, "localStorage", { value: local, configurable: true });
    Object.defineProperty(globalThis, "document", { value: page, configurable: true });
    try {
      // The cookie alone (local storage cleared): Admin follows it, as the server does, and both stores hold it again.
      jar = "other=1; ragon_language=ar";
      expect(resolveAdminLocale({ languages: ["en-US"] })).toBe("ar");
      storeAdminLanguage(storedAdminLanguage());
      expect(store.get("ragon.language")).toBe("ar");
      // Local storage alone (the cookie expired): the cookie is written back for the server.
      jar = "other=1";
      store.set("ragon.language", "ja");
      storeAdminLanguage(storedAdminLanguage());
      expect(jar).toContain("ragon_language=ja");
      // Back to the browser's languages clears both.
      storeAdminLanguage(null);
      expect(jar).not.toContain("ragon_language");
      expect(resolveAdminLocale({ languages: ["de"] })).toBe("de");
    } finally {
      Reflect.deleteProperty(globalThis, "localStorage");
      Reflect.deleteProperty(globalThis, "document");
    }
  });

  it("prints the fleet counts in every Arabic plural form on the Dashboard", () => {
    setAdminLocale("ar");
    const counts = [0, 1, 2, 5, 23, 100];
    expect(new Set(counts.map(count => dashboardText.noProblems(count))).size).toBe(counts.length);
    expect(dashboardText.showingNodes(2, 3)).not.toBe(dashboardText.showingNodes(2, 5));
    for (const count of [0, 5, 23, 100]) {
      expect(dashboardText.noProblems(count)).toContain(String(count));
      expect(dashboardText.showingNodes(2, count)).toContain(String(count));
    }
  });
});
