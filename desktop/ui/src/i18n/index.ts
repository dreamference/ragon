import english from "../../i18n/en.json";
import { formatMessage, formatNumber, type MessageValues } from "./format";

export { checkTranslationRow } from "./check";
export { formatNumber } from "./format";

// Keep the web UI's language metadata inside desktop/ui so it is part of the UI build inputs.
export const adminLocales = [
  "en", "zh", "hi", "es", "ar", "fr", "bn", "pt", "id", "ur",
  "ru", "de", "ja", "pcm", "mr", "vi", "te", "sw", "ha", "tr",
] as const;

export type AdminLocale = (typeof adminLocales)[number];
export type AdminMessage = keyof typeof english;

/** Each language's own name, as the website's language menu writes it. */
export const adminLanguageNames: Readonly<Record<AdminLocale, string>> = {
  en: "English", zh: "简体中文", hi: "हिन्दी", es: "Español", ar: "العربية", fr: "Français",
  bn: "বাংলা", pt: "Português", id: "Bahasa Indonesia", ur: "اردو", ru: "Русский", de: "Deutsch",
  ja: "日本語", pcm: "Naijá", mr: "मराठी", vi: "Tiếng Việt", te: "తెలుగు", sw: "Kiswahili",
  ha: "Hausa", tr: "Türkçe",
};

/** Where the explicit language choice is kept: read synchronously before the first render in both hosts. */
export const LANGUAGE_KEY = "ragon.language";
/** The same choice for pages the server renders before any script runs. */
export const LANGUAGE_COOKIE = "ragon_language";

type BrowserPreferences = { languages?: readonly string[]; language?: string };
type LocaleAttributes = { lang: string; dir: "ltr" | "rtl" };
type Table = Record<string, unknown>;

// English ships in the bundle; each other language is its own chunk, fetched once before Admin renders.
const loaders = import.meta.glob<Table>(["../../i18n/*.json", "!../../i18n/en.json"], { import: "default" });
const loaded = new Map<AdminLocale, Table>();

export function isAdminLocale(code: unknown): code is AdminLocale {
  return adminLocales.some((locale) => locale === code);
}

/**
 * The language the person chose in Admin Settings, or null for the browser's. The choice lives in local
 * storage and in the cookie the server reads for the sign-in and account pages; either one alone still
 * counts (local storage first), so Admin and those pages never split when one store is cleared.
 */
export function storedAdminLanguage(): AdminLocale | null {
  let stored: string | null | undefined;
  try {
    stored = globalThis.localStorage?.getItem(LANGUAGE_KEY);
  } catch {
    stored = null;
  }
  if (isAdminLocale(stored)) return stored;
  const cookie = typeof document === "undefined" ? undefined
    : document.cookie.split(/;\s*/).find((pair) => pair.startsWith(`${LANGUAGE_COOKIE}=`))?.slice(LANGUAGE_COOKIE.length + 1);
  return isAdminLocale(cookie) ? cookie : null;
}

/** Keep an explicit choice (null returns to the browser's languages). */
export function storeAdminLanguage(locale: AdminLocale | null): void {
  // The server renders the sign-in, pairing and account pages before any script runs: it reads this cookie.
  if (typeof document !== "undefined") {
    document.cookie = locale
      ? `${LANGUAGE_COOKIE}=${locale}; Path=/; Max-Age=31536000; SameSite=Strict`
      : `${LANGUAGE_COOKIE}=; Path=/; Max-Age=0; SameSite=Strict`;
  }
  try {
    if (locale) globalThis.localStorage?.setItem(LANGUAGE_KEY, locale);
    else globalThis.localStorage?.removeItem(LANGUAGE_KEY);
  } catch {
    // Blocked storage: the choice holds for this page only.
  }
}

/** The explicit choice first, then the browser's languages in order, then English (the website's rule). */
export function resolveAdminLocale(
  browser: BrowserPreferences | undefined = typeof navigator === "undefined" ? undefined : navigator,
  explicit: AdminLocale | null = storedAdminLanguage(),
): AdminLocale {
  if (explicit) return explicit;
  const preferences = browser?.languages?.length ? browser.languages : [browser?.language];
  for (const preference of preferences) {
    const primary = preference?.toLowerCase().split(/[-_]/, 1)[0];
    if (primary && isAdminLocale(primary)) return primary;
  }
  return "en";
}

export function adminLocaleAttributes(locale: AdminLocale): LocaleAttributes {
  return {
    lang: locale === "zh" ? "zh-Hans" : locale,
    dir: locale === "ar" || locale === "ur" ? "rtl" : "ltr",
  };
}

let current: AdminLocale = "en";
let reverse: Map<string, string> | null = null;

/** The language Admin texts are shown in now. */
export function adminLocale(): AdminLocale {
  return current;
}

/** Switch the language the localized text modules answer in. */
export function setAdminLocale(locale: AdminLocale): void {
  current = locale;
}

/** Fetch a language's table; until it is in, that language's texts read as English. */
export async function loadAdminLocale(locale: AdminLocale): Promise<void> {
  if (locale === "en" || loaded.has(locale)) return;
  const load = loaders[`../../i18n/${locale}.json`];
  if (load) loaded.set(locale, await load());
}

/** Set the page's lang and dir for Admin; returns a function that puts the previous ones back. */
export function applyAdminDocument(locale: AdminLocale = current, root?: HTMLElement): () => void {
  const element = root ?? (typeof document === "undefined" ? undefined : document.documentElement);
  if (!element) return () => {};
  const before = { lang: element.lang, dir: element.dir };
  const { lang, dir } = adminLocaleAttributes(locale);
  element.lang = lang;
  element.dir = dir;
  return () => {
    element.lang = before.lang;
    element.dir = before.dir;
  };
}

// English text to its key. The first key with a given English text names it; equal English shares one translation.
function keyFor(text: string): string | undefined {
  if (!reverse) {
    reverse = new Map();
    for (const [key, value] of Object.entries(english)) if (!reverse.has(value)) reverse.set(value, key);
  }
  return reverse.get(text);
}

function lookup(locale: AdminLocale, key: string | undefined): string | undefined {
  if (!key || locale === "en") return undefined;
  const table = loaded.get(locale);
  const value = table && Object.hasOwn(table, key) ? table[key] : undefined;
  return typeof value === "string" && value.trim() ? value : undefined;
}

/** The current language's text for an English source text; the English itself when it has no row. */
export function translate(text: string, locale: AdminLocale = current): string {
  return lookup(locale, keyFor(text)) ?? text;
}

/**
 * Format an English message (ICU subset: {name}, plural, select) in the current language.
 * Numbers follow the language's digits and grouping; text arguments are isolated in RTL languages.
 */
export function msg(englishMessage: string, values: MessageValues = {}, locale: AdminLocale = current): string {
  const translated = lookup(locale, keyFor(englishMessage));
  const message = translated ?? englishMessage;
  const rtl = adminLocaleAttributes(locale).dir === "rtl";
  // Without a row the English source is shown, so English plural rules choose its form.
  const text = formatMessage(message, values, locale, rtl, englishMessage, translated === undefined ? "en" : locale);
  // A message without right-to-left letters (a value and its unit, "{used} / {total} GB") reads left to right.
  return rtl && !RTL_LETTER.test(message) ? `\u2066${text}\u2069` : text;
}

const RTL_LETTER = /[\u0590-\u08FF\uFB1D-\uFDFF\uFE70-\uFEFF]/;

/** A raw identifier (a version, a model or a path) shown on its own: isolated in right-to-left languages. */
export function isolated(text: string, locale: AdminLocale = current): string {
  return adminLocaleAttributes(locale).dir === "rtl" && text ? `\u2068${text}\u2069` : text;
}

/** A date and time in the current language; UTC unless a zone is given. */
export function formatDateTime(value: Date | number, options: Intl.DateTimeFormatOptions = {}, locale: AdminLocale = current): string {
  const date = typeof value === "number" ? new Date(value) : value;
  return new Intl.DateTimeFormat(dateTag(locale), { dateStyle: "medium", timeStyle: "short", timeZone: "UTC", ...options }).format(date);
}

// Chromium (the browser and the desktop app) ships no month names for some languages and prints "M12";
// those dates use the region's English form instead.
const DATE_FALLBACK: Partial<Record<AdminLocale, string>> = { ha: "en-NG", pcm: "en-NG", sw: "en-KE" };
const dateTags = new Map<AdminLocale, string>();

/** The tag dates are formatted with: the language's own unless this engine lacks its month names. */
export function dateTag(locale: AdminLocale, monthName: (tag: string) => string = shortMonth): string {
  const probed = monthName === shortMonth;
  const cached = probed ? dateTags.get(locale) : undefined;
  if (cached) return cached;
  const own = locale === "ar" ? "ar-u-nu-latn" : adminLocaleAttributes(locale).lang;
  const fallback = DATE_FALLBACK[locale];
  const tag = fallback && /^M\d+$/.test(monthName(own)) ? fallback : own;
  if (probed) dateTags.set(locale, tag);
  return tag;
}

function shortMonth(tag: string): string {
  return new Intl.DateTimeFormat(tag, { month: "short", timeZone: "UTC" }).formatToParts(0).find(part => part.type === "month")?.value ?? "";
}

/** A number in the current language. */
export function formatAdminNumber(value: number, options: Intl.NumberFormatOptions = {}, locale: AdminLocale = current): string {
  return formatNumber(locale, value, options);
}

const wrapped = new WeakMap<object, unknown>();

/**
 * Back an English text module with the current language. Strings are looked up by their English
 * text when read, nested objects likewise; functions run as written and translate through msg().
 * The exported shape stays the same, so call sites keep `text.name` and `text.sentence(value)`.
 */
export function localized<T extends object>(source: T, locale?: AdminLocale): T {
  const known = locale === undefined ? wrapped.get(source) : undefined;
  if (known) return known as T;
  const proxy = new Proxy(source, {
    get(target, property, receiver) {
      const value: unknown = Reflect.get(target, property, receiver);
      if (typeof value === "string") return translate(value, locale);
      if (Array.isArray(value) || (value && Object.getPrototypeOf(value) === Object.prototype)) return localized(value as object, locale);
      return value;
    },
  });
  if (locale === undefined) wrapped.set(source, proxy);
  return proxy;
}

/** Plain-text messages of the shared table by key (kept for the original area and shell keys). */
export function createAdminI18n(locale: AdminLocale = resolveAdminLocale()) {
  return {
    locale,
    attributes: adminLocaleAttributes(locale),
    t(key: AdminMessage, values: MessageValues = {}): string {
      const translated = lookup(locale, key);
      return formatMessage(translated ?? english[key], values, locale, false, key, translated === undefined ? "en" : locale);
    },
  };
}
