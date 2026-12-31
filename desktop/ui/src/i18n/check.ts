import english from "../../i18n/en.json";
import { countlessPluralArguments, inflectedCases, messageArguments, parseMessage, pluralCases, shownArguments, visibleText } from "./format";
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

/**
 * Counts that stand apart from their noun, which then keeps one form for every number: "Строк: {total}" (Lines: 5),
 * "Выбрать видимые узлы ({count})" (Select the visible nodes (5)). Each is one text of one language.
 */
const COUNT_LABELS: Partial<Record<AdminLocale, readonly AdminMessage[]>> = {
  ru: [
    "admin.accounts.accountsText.sessionsSummary",
    "admin.audit.auditText.showingCount.2",
    "admin.dashboard.dashboardText.selectVisibleNodes",
    "admin.dashboard.dashboardText.runOnSelectedScoped",
    "admin.dashboard.dashboardText.runOnSelectedScoped.2",
    "admin.energy.energyText.showingReadings.2",
    "admin.energy.energyText.showingDays.2",
  ],
};

/** Whether every place of this count is apart from any noun: "…: {name}" at the end, or "({name})". */
function standsApart(message: string, name: string): boolean {
  const place = `{${name}}`;
  const rest = message.replaceAll(`(${place})`, "");
  return !(rest.endsWith(`: ${place}`) ? rest.slice(0, -place.length) : rest).includes(place);
}

// A plural case the language never selects is harmless; a missing "other" is caught by the parser.
// A count that inflects its noun in English does so in every language with several forms, in each form it has.
function pluralsValid(source: string, message: string, locale: AdminLocale, key: AdminMessage): boolean {
  const plurals = pluralCases(message);
  for (const cases of plurals.values()) if (!cases.includes("other")) return false;
  const needed = inflectedCases(locale);
  const label = COUNT_LABELS[locale]?.includes(key) ?? false;
  return [...pluralCases(source).keys()].every((name) => (label && !plurals.has(name)
    ? standsApart(message, name)
    : needed.every((each) => plurals.get(name)?.includes(each))));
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
    if (!argumentsMatch(source[key], message) || !pluralsValid(source[key], message, locale, key)) {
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
