import english from "../../i18n/en.json";
import { countlessPluralArguments, messageArguments, parseMessage, pluralCases, shownArguments, visibleText } from "./format";
import type { AdminLocale, AdminMessage } from "./index";

export type TranslationIssue = {
  key: string;
  issue: "missing" | "unknown" | "empty" | "invalid" | "placeholders" | "too-long" | "untranslated" | "bidi-control" | "hidden-value";
};

// The arguments a translation reads must be the English ones. A language without plural forms may
// read a plural count as a plain number and the other way round. Top-level arguments outside plurals
// keep their count (a repeated argument stays repeated); inside cases a language may drop or repeat them.
function argumentsMatch(englishMessage: string, translation: string): boolean {
  try {
    const kinds = (message: string) => new Map(Array.from(messageArguments(message),
      ([name, kind]) => [name, kind === "plural" ? "plain" : kind] as const));
    const counted = (message: string, skip: Set<string>) => parseMessage(message)
      .flatMap((node) => (node.kind === "argument" && !skip.has(node.name) ? [node.name] : [])).sort().join(",");
    const before = kinds(englishMessage);
    const after = kinds(translation);
    if (before.size !== after.size) return false;
    for (const [name, kind] of before) if (after.get(name) !== kind) return false;
    const plurals = new Set([...pluralCases(englishMessage).keys(), ...pluralCases(translation).keys()]);
    return counted(englishMessage, plurals) === counted(translation, plurals);
  } catch {
    return false;
  }
}

// Count visible template text. Interpolated node names and other runtime values have their own limits.
// Labels stay short; sentences and help texts may grow in languages that need more words than English.
function characterLimit(key: string, source: string): number {
  if (key.startsWith("admin.area.") || key.startsWith("admin.node.") || key === "mode.admin") {
    return 40;
  }
  if (key === "admin.pageTitle") return 60;
  return Math.max(240, Math.ceil(Array.from(source).length * 2.5));
}

// A plural case the language never selects is harmless; a missing "other" is caught by the parser.
function pluralsValid(message: string, locale: AdminLocale, key: AdminMessage): boolean {
  const plurals = pluralCases(message);
  for (const cases of plurals.values()) if (!cases.includes("other")) return false;
  // The Arabic active-session label needs distinct singular and dual nouns and adjectives.
  if (locale === "ar" && key === "admin.accounts.accountsText.sessionsSummary") {
    const count = plurals.get("count");
    return Boolean(count?.includes("one") && count.includes("two"));
  }
  return true;
}

const BIDI_CONTROL = /[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/u;

/** Validate one locale against English. Exemptions are for intentionally identical text. */
export function checkTranslationRow(
  locale: AdminLocale,
  row: Record<string, unknown>,
  sharedMessages: readonly AdminMessage[] = [],
): TranslationIssue[] {
  const issues: TranslationIssue[] = [];
  const source = english as Record<string, string>;
  for (const key of Object.keys(row)) {
    if (!Object.hasOwn(source, key)) issues.push({ key, issue: "unknown" });
  }
  for (const key of Object.keys(source) as AdminMessage[]) {
    if (!Object.hasOwn(row, key)) {
      issues.push({ key, issue: "missing" });
      continue;
    }
    const value = row[key];
    if (typeof value !== "string") {
      issues.push({ key, issue: "invalid" });
      continue;
    }
    const message = value.trim();
    if (!message) {
      issues.push({ key, issue: "empty" });
      continue;
    }
    if (!argumentsMatch(source[key], message) || !pluralsValid(message, locale, key)) {
      issues.push({ key, issue: "placeholders" });
      continue;
    }
    // Direction is set by the page and by isolate wrapping at render time; marks in a table get copied with the text.
    if (BIDI_CONTROL.test(message)) {
      issues.push({ key, issue: "bidi-control" });
      continue;
    }
    parseMessage(message);
    // A count or value the English prints ("Showing {shown} of # nodes") is printed in every language.
    // Every case that stands for several counts prints the number too ("many {# عقدة}", not "many {عقدة}").
    const shown = shownArguments(message);
    const countless = countlessPluralArguments(message, locale);
    if ([...shownArguments(source[key])].some((name) => !shown.has(name) || countless.has(name))) {
      issues.push({ key, issue: "hidden-value" });
      continue;
    }
    if (Array.from(visibleText(message)).length > characterLimit(key, visibleText(source[key]))) {
      issues.push({ key, issue: "too-long" });
    }
    // Units, symbols and placeholders alone ("{value} GiB", "{node}: {why}") read the same in every language.
    const words = /\p{Ll}{3,}/u.test(visibleText(source[key]));
    if (locale !== "en" && words && message === source[key] && !sharedMessages.includes(key)) {
      issues.push({ key, issue: "untranslated" });
    }
  }
  return issues;
}
