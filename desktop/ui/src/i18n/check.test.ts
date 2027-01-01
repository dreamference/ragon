import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { beforeAll, describe, expect, it } from "vitest";
import websiteLanguages from "../../../../website/src/languages.json";
import english from "../../i18n/en.json";
import shared from "../../i18n/shared/keys.json";
import {
  adminLocaleAttributes,
  adminLocales,
  type AdminLocale,
  type AdminMessage,
  checkTranslationRow,
  createAdminI18n,
  loadAdminLocale,
  resolveAdminLocale,
} from "./index";

const rows = import.meta.glob<Record<string, unknown>>("../../i18n/*.json", {
  eager: true,
  import: "default",
});

// These four Ask strings use English until the remaining translation rows land.
function checkShippedRow(locale: AdminLocale, row: Record<string, unknown>, keep: AdminMessage[]) {
  return checkTranslationRow(locale, row, keep).filter(({ key, issue }) =>
    locale === "en" || issue !== "missing" || !["admin.ask.firstUse", "admin.ask.actingNotice", "admin.ask.cardDropped", "admin.ask.review.modeUnknown"].includes(key));
}

beforeAll(() => Promise.all(adminLocales.map(loadAdminLocale)).then(() => undefined));

describe("Admin translation rows (T18)", () => {
  it("uses the website's exact language set, HTML tags and directions", () => {
    expect(adminLocales).toEqual(websiteLanguages.map(({ code }) => code));
    expect(adminLocales.map(adminLocaleAttributes)).toEqual(
      websiteLanguages.map(({ code, html, dir }) => ({ lang: html ?? code, dir })),
    );
  });

  it("translates the Delete-user dialog body in every language (N3)", () => {
    const key = "admin.accounts.accountsText.deleteEffect";
    const same = Object.entries(rows)
      .filter(([path]) => !path.endsWith("/en.json"))
      .filter(([, row]) => row[key] === (english as Record<string, string>)[key])
      .map(([path]) => path);
    expect(same).toEqual([]);
    // Pidgin: the body is not the English sentence in other words (N3: it read "Turn {name} off ... revoke ... immediately").
    expect(rows["../../i18n/pcm.json"][key]).not.toMatch(/\b(revoke|immediately|hold the data|Turn)\b/);
  });

  // Bug #6978: enable strict expected failure when reproducing under load.
  (import.meta.env.VITE_REPRO_6978 === "1" ? it.fails : it)("checks English and every locale shipped with the UI", () => {
    expect(rows["../../i18n/en.json"]).toEqual(english);
    for (const [path, row] of Object.entries(rows)) {
      const locale = adminLocales.find((code) => path === `../../i18n/${code}.json`);
      if (!locale) throw new Error(`Unexpected translation row: ${path}`);
      const keep = (shared as Record<string, AdminMessage[]>)[locale] ?? [];
      expect(checkShippedRow(locale, row, keep), locale).toEqual([]);
    }
  });

  it("shares only keys that exist and still read the same as English", () => {
    for (const [locale, keys] of Object.entries(shared as Record<string, string[]>)) {
      expect(adminLocales, locale).toContain(locale);
      const row = rows[`../../i18n/${locale}.json`] ?? {};
      for (const key of keys) {
        expect(english, `${locale} ${key}`).toHaveProperty([key]);
        expect(row[key], `${locale} ${key}`).toBe(english[key as keyof typeof english]);
      }
    }
  });

  // The window has no Node types: these Node modules are taken at run time, by name.
  it("keeps en.json in step with the text modules (extract.mjs --check)", async () => {
    const childName = "node:child_process";
    const child = (await import(/* @vite-ignore */ childName)) as {
      spawnSync(command: string, args: string[], options: { encoding: "utf8" }): { status: number | null; stderr: string };
    };
    const urlName = "node:url";
    const { fileURLToPath } = (await import(/* @vite-ignore */ urlName)) as {
      fileURLToPath(url: URL): string;
    };
    const node = (globalThis as unknown as { process: { execPath: string } }).process.execPath;
    const script = fileURLToPath(new URL("../../i18n/extract.mjs", import.meta.url));
    const run = child.spawnSync(node, [script, "--check"], { encoding: "utf8" });
    expect(run.stderr).toBe("");
    expect(run.status).toBe(0);
  }, 60_000);

  it("shares only short labels, names and units with English", () => {
    const words = (text: string) => text.replace(/<[^>]+>|\{[^{}]*\}/g, " ").match(/[A-Za-z][\w.-]*/g) ?? [];
    for (const [locale, keys] of Object.entries(shared as Record<string, string[]>)) {
      for (const key of keys) {
        const source = english[key as keyof typeof english] ?? "";
        expect(words(source).length, `${locale} ${key}: ${source}`).toBeLessThanOrEqual(3);
      }
    }
  });

  it("fails a planted translation that drops a count the English prints", () => {
    const key = "admin.dashboard.dashboardText.showingNodes";
    const row = { ...english, [key]: "Showing {shown} of {total, plural, one {node} other {nodes}}" };
    expect(checkTranslationRow("en", row)).toEqual([{ key, issue: "hidden-value" }]);
  });

  it("rejects a plain Arabic active-session count (bug #5786)", () => {
    const key = "admin.accounts.accountsText.sessionsSummary";
    const arabic = rows["../../i18n/ar.json"];
    const keep = shared.ar as AdminMessage[];
    const plain = { ...arabic, [key]: "{count} جلسات نشطة" };
    expect(checkShippedRow("ar", plain, keep)).toContainEqual({ key, issue: "placeholders" });
    const plural = { ...arabic, [key]: "{count, plural, one {جلسة نشطة واحدة} two {جلستان نشطتان} few {# جلسات نشطة} many {# جلسة نشطة} other {# جلسة نشطة}}" };
    expect(checkShippedRow("ar", plural, keep).filter((issue) => issue.key === key)).toEqual([]);
    const japanese = rows["../../i18n/ja.json"];
    expect(checkShippedRow("ja", japanese, shared.ja as AdminMessage[]).filter((issue) => issue.key === key)).toEqual([]);
  });

  (import.meta.env.VITE_REPRO_6978 === "1" ? it.fails : it)("rejects a plain count, or a missing form, for every inflected noun of every language (bug #5786)", () => {
    const counted = Object.entries(english as Record<string, string>).filter(([, text]) => /^[^{]*(?:\{\w+\}[^{]*)*\{\w+, plural, one \{[^{}]*\} other \{[^{}]*\}\}/.test(text));
    expect(counted.length).toBeGreaterThan(30);
    const labels: string[] = [];
    for (const [path, row] of Object.entries(rows)) {
      const locale = adminLocales.find((code) => path === `../../i18n/${code}.json`)!;
      const forms = new Set(Array.from({ length: 101 }, (_, n) => new Intl.PluralRules(locale).select(n)));
      const keep = (shared as Record<string, AdminMessage[]>)[locale] ?? [];
      const plain = Object.fromEntries(counted.map(([key, text]) => [key, text.replace(/\{(\w+), plural, one \{[^{}]*\} other \{[^{}]*\}\}/g, "{$1} x")]));
      const refused = new Set(checkShippedRow(locale, { ...row, ...plain }, keep).filter(({ issue }) => issue === "placeholders").map(({ key }) => key));
      if (forms.size === 1) expect([...refused], locale).toEqual([]);
      else labels.push(...counted.filter(([key]) => !refused.has(key)).map(([key]) => `${locale} ${key}`));
    }
    expect(labels).toEqual([]);
    // Russian counts may stand apart from their noun ("Строк: 5"), and only as they are written apart.
    const ru = rows["../../i18n/ru.json"];
    const apart = {
      "admin.accounts.accountsText.sessionsSummary": "{count} активных сессий",
      "admin.audit.auditText.showingCount.2": "{total} строк",
      "admin.dashboard.dashboardText.selectVisibleNodes": "Выбрать {count} видимые узлы",
      "admin.dashboard.dashboardText.runOnSelectedScoped": "Выполнить на {count} выбранных подходящих узлах",
      "admin.dashboard.dashboardText.runOnSelectedScoped.2": "Выполнить на выбранных узлах: {count} узлов",
      "admin.energy.energyText.showingReadings.2": "Показано {total} показаний",
      "admin.energy.energyText.showingDays.2": "Показано дней ({total}) и ещё {total} дней",
    };
    for (const [each, beside] of Object.entries(apart)) {
      const refusals = (text: string) => checkShippedRow("ru", { ...ru, [each]: text }, shared.ru as AdminMessage[]).filter((issue) => issue.key === each);
      expect(refusals(ru[each] as string), each).toEqual([]);
      expect(refusals(beside), each).toContainEqual({ key: each, issue: "placeholders" });
    }
    const key = "admin.keys.keysText.showingKeys.2";
    const twoForms = "Показано {matching} из {total, plural, one {# API-ключа} other {# API-ключей}}";
    expect(checkShippedRow("ru", { ...rows["../../i18n/ru.json"], [key]: twoForms }, shared.ru as AdminMessage[])).toContainEqual({ key, issue: "placeholders" });
  });

  it("inflects the counts that were plain in Russian and Arabic (bug #5786)", () => {
    const key = "admin.keys.keysText.showingKeys.2";
    const read = (locale: AdminLocale, total: number) => createAdminI18n(locale).t(key, { matching: 1, total }).replace(/[\u2066-\u2069]/g, "");
    expect([1, 3, 11, 21].map((total) => read("ru", total))).toEqual(["1 API-ключа", "3 API-ключей", "11 API-ключей", "21 API-ключа"].map((text) => `Показано 1 из ${text}`));
    expect([1, 2, 3, 11].map((total) => read("ar", total))).toEqual(["مفتاح API واحد", "مفتاحي API", "3 مفاتيح API", "11 مفتاح API"].map((text) => `عرض 1 من أصل ${text}`));
  });

  it("inflects the shipped Arabic active-session count (bug #5786)", () => {
    const { t } = createAdminI18n("ar");
    const key = "admin.accounts.accountsText.sessionsSummary";
    expect(t(key, { count: 1 })).toBe("جلسة نشطة واحدة");
    expect(t(key, { count: 2 })).toBe("جلستان نشطتان");
    expect(t(key, { count: 3 })).toContain("جلسات نشطة");
  });

  it("fails a planted plural case that covers several counts but prints none", () => {
    const key = "admin.dashboard.dashboardText.showingNodes";
    const arabic = rows["../../i18n/ar.json"] as Record<string, string>;
    const keep = (shared as Record<string, AdminMessage[]>).ar ?? [];
    expect(arabic[key]).toContain("many {# ");
    expect(checkShippedRow("ar", arabic, keep)).toEqual([]);
    // "many" covers 11 to 99 in Arabic: without "#" the total 23 would vanish from "Showing 2 of 23".
    const planted = { ...arabic, [key]: arabic[key].replace("many {# ", "many {") };
    expect(checkShippedRow("ar", planted, keep)).toEqual([{ key, issue: "hidden-value" }]);
    // A case that stands for one count may name it in words.
    expect(arabic[key]).toMatch(/one \{[^#}]+\}/u);
  });

  it("leaves no sentence of the public pages in English", () => {
    const tables = import.meta.glob<Record<string, string>>("../../../../ragon-rs/web/static/i18n/*.json", { eager: true, import: "default" });
    const source = tables["../../../../ragon-rs/web/static/i18n/en.json"];
    const words = (text: string) => text.replace(/<[^>]+>|\{[^{}]*\}/g, " ").match(/[A-Za-z]{3,}/g) ?? [];
    expect(Object.keys(tables)).toHaveLength(20);
    for (const [path, table] of Object.entries(tables)) {
      if (path.endsWith("/en.json")) continue;
      for (const [key, text] of Object.entries(source)) {
        if (words(text).length > 3) expect(table[key], `${path} ${key}`).not.toBe(text);
      }
    }
  });

  it("fails a planted direction mark", () => {
    const row = { ...english, "admin.pageTitle": "\u200e{area} on {node}" };
    expect(checkTranslationRow("en", row)).toEqual([{ key: "admin.pageTitle", issue: "bidi-control" }]);
  });

  it("fails a planted missing key", () => {
    const row: Record<string, unknown> = { ...english };
    delete row["admin.pageTitle"];
    expect(checkTranslationRow("en", row)).toEqual([
      { key: "admin.pageTitle", issue: "missing" },
    ]);
  });

  it.each(["Open {area}", "{area} on {node} {node}", "{area} on {node"])(
    "fails a dropped, duplicated or malformed placeholder: %s",
    (title) => {
      expect(checkTranslationRow("en", { ...english, "admin.pageTitle": title })).toEqual([
        { key: "admin.pageTitle", issue: "placeholders" },
      ]);
    },
  );

  it("allows placeholders to be reordered", () => {
    const row = { ...english, "admin.pageTitle": "{node}: {area}" };
    expect(checkTranslationRow("en", row)).toEqual([]);
  });

  it("fails invalid values, unexpected keys and copy beyond the label limit", () => {
    const row = {
      ...english,
      "mode.admin": "𐐀".repeat(41),
      "admin.cancel": " ",
      "admin.close": null,
      "admin.unknown": "Unknown",
    };
    expect(checkTranslationRow("en", row)).toEqual([
      { key: "admin.unknown", issue: "unknown" },
      { key: "mode.admin", issue: "too-long" },
      { key: "admin.cancel", issue: "empty" },
      { key: "admin.close", issue: "invalid" },
    ]);
    expect(checkTranslationRow("en", { ...english, "mode.admin": "𐐀".repeat(40) })).toEqual([]);
  });

  it("fails an untranslated value unless the row explicitly shares that text", () => {
    const key = "admin.area.forge";
    const row = { ...english, [key]: ` ${english[key]} ` };
    expect(checkTranslationRow("fr", row)).toContainEqual({ key, issue: "untranslated" });
    expect(checkTranslationRow("fr", row, [key])).not.toContainEqual({ key, issue: "untranslated" });
  });
});

describe("Admin browser language and layout (T18)", () => {
  it.each([
    [{ languages: ["it-IT", "AR-eg"], language: "en-US" }, "ar"],
    [{ languages: ["en-GB", "ar"] }, "en"],
    [{ languages: ["zh-Hans-CN"] }, "zh"],
    [{ languages: [], language: "pt_BR" }, "pt"],
    [{ language: "pcm-NG" }, "pcm"],
    [{ languages: ["it-IT", "ko"], language: "it-IT" }, "en"],
    [{}, "en"],
  ] as const)("uses the first supported browser preference: %j", (browser, expected) => {
    expect(resolveAdminLocale(browser)).toBe(expected);
  });

  it("marks the same container right-to-left for Arabic and Urdu", () => {
    const render = (language: string) => {
      const i18n = createAdminI18n(resolveAdminLocale({ language }));
      return renderToStaticMarkup(createElement("section", i18n.attributes));
    };
    expect(render("ar-EG")).toMatchInlineSnapshot(`"<section lang="ar" dir="rtl"></section>"`);
    expect(render("ur-PK")).toMatchInlineSnapshot(`"<section lang="ur" dir="rtl"></section>"`);
    expect(render("pt-BR")).toMatchInlineSnapshot(`"<section lang="pt" dir="ltr"></section>"`);
  });

  it("formats plain text in one pass, checks arguments and falls back to English", () => {
    const { t } = createAdminI18n("en");
    expect(t("admin.pageTitle", { area: "Server", node: "Node {area} $&" })).toBe(
      "Server on Node {area} $&",
    );
    expect(() => t("admin.pageTitle", { area: "Server" })).toThrow(
      "Missing placeholder node for admin.pageTitle",
    );
    // An absent row (English text, English plural rules) is fallback.test.ts, with a table that lacks it.
  });
});
