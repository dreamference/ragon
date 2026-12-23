/** Every user-facing string of the extension, in one module, and its 20 languages (IE-9). */

import en from "./i18n/en.json";
import zh from "./i18n/zh.json";
import hi from "./i18n/hi.json";
import es from "./i18n/es.json";
import ar from "./i18n/ar.json";
import fr from "./i18n/fr.json";
import bn from "./i18n/bn.json";
import pt from "./i18n/pt.json";
import id from "./i18n/id.json";
import ur from "./i18n/ur.json";
import ru from "./i18n/ru.json";
import de from "./i18n/de.json";
import ja from "./i18n/ja.json";
import pcm from "./i18n/pcm.json";
import mr from "./i18n/mr.json";
import vi from "./i18n/vi.json";
import te from "./i18n/te.json";
import sw from "./i18n/sw.json";
import ha from "./i18n/ha.json";
import tr from "./i18n/tr.json";

export const STRINGS = en;

/** Shell commands, the same in every language. */
export const INSTALL_COMMANDS = {
  posix: "bash install.sh",
  windows: "powershell -ExecutionPolicy Bypass -File .\\install.ps1",
} as const;

export type StringKey = keyof typeof STRINGS;
export type Strings = Record<StringKey, string>;

/** Keys whose text is the product name alone: a language file may repeat the English value. */
export const SHARED_WITH_ENGLISH: readonly StringKey[] = ["panelTitle", "viewContainerTitle", "tabTitle"];

/** The site's languages, in the site's order; `en` is the base. */
export const LANGUAGES = ['en', 'zh', 'hi', 'es', 'ar', 'fr', 'bn', 'pt', 'id', 'ur', 'ru', 'de', 'ja', 'pcm', 'mr', 'vi', 'te', 'sw', 'ha', 'tr'] as const;
export type Language = (typeof LANGUAGES)[number];

/** Right-to-left languages, for the page's `dir`. */
export const RTL: readonly Language[] = ["ar", "ur"];

export const TABLES: Record<Language, Strings> = { en, zh, hi, es, ar, fr, bn, pt, id, ur, ru, de, ja, pcm, mr, vi, te, sw, ha, tr };

/** The language a VS Code UI language id (`vscode.env.language`, e.g. `pt-br`, `zh-tw`, `de`) selects; English when none. */
export function languageOf(id: string | undefined): Language {
  const base = (id ?? "").toLowerCase().split(/[-_]/)[0];
  return (LANGUAGES as readonly string[]).includes(base) ? (base as Language) : "en";
}

/** The strings for a VS Code UI language id. */
export function stringsFor(id: string | undefined): Strings {
  return TABLES[languageOf(id)];
}

/** `text` with each `{name}` replaced by its value, in one pass: a value that holds braces stays as it is. */
export function fillText(text: string, values: Record<string, string>): string {
  return text.replace(/\{(\w+)\}/g, (all, name: string) => values[name] ?? all);
}
