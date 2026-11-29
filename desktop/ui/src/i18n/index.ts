import english from "../../i18n/en.json";
import { placeholders } from "./placeholders";

export { checkTranslationRow } from "./check";

// Keep the web UI's language metadata inside desktop/ui so it is part of the UI build inputs.
export const adminLocales = [
  "en", "zh", "hi", "es", "ar", "fr", "bn", "pt", "id", "ur",
  "ru", "de", "ja", "pcm", "mr", "vi", "te", "sw", "ha", "tr",
] as const;

export type AdminLocale = (typeof adminLocales)[number];
export type AdminMessage = keyof typeof english;

type BrowserPreferences = { languages?: readonly string[]; language?: string };
type MessageValues = Readonly<Record<string, string | number>>;
type LocaleAttributes = { lang: string; dir: "ltr" | "rtl" };

const tables = import.meta.glob<Record<string, unknown>>("../../i18n/*.json", {
  eager: true,
  import: "default",
});

function isAdminLocale(code: string): code is AdminLocale {
  return adminLocales.some((locale) => locale === code);
}

export function resolveAdminLocale(
  browser: BrowserPreferences | undefined = typeof navigator === "undefined" ? undefined : navigator,
): AdminLocale {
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

/** Apply attributes to the Admin container and render all messages as plain text. */
export function createAdminI18n(locale = resolveAdminLocale()) {
  const table = tables[`../../i18n/${locale}.json`];
  return {
    locale,
    attributes: adminLocaleAttributes(locale),
    t(key: AdminMessage, values: MessageValues = {}): string {
      const localized = table && Object.hasOwn(table, key) ? table[key] : undefined;
      const message = typeof localized === "string" && localized.trim() ? localized : english[key];
      return message.replace(placeholders, (_match, name: string) => {
        if (!Object.hasOwn(values, name)) throw new Error(`Missing placeholder ${name} for ${key}`);
        return String(values[name]);
      });
    },
  };
}
