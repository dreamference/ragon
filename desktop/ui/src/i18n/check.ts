import english from "../../i18n/en.json";
import type { AdminLocale, AdminMessage } from "./index";
import { placeholders } from "./placeholders";

export type TranslationIssue = {
  key: string;
  issue: "missing" | "unknown" | "empty" | "invalid" | "placeholders" | "too-long" | "untranslated";
};

function argumentNames(message: string): string[] {
  return Array.from(message.matchAll(placeholders), (match) => match[1]).sort();
}

// Count visible template text. Interpolated node names and other runtime values have their own limits.
function characterLimit(key: string): number {
  if (key.startsWith("admin.area.") || key.startsWith("admin.node.") || key === "mode.admin") {
    return 40;
  }
  return key === "admin.pageTitle" ? 60 : 240;
}

/** Validate one locale against English. Exemptions are for intentionally identical text. */
export function checkTranslationRow(
  locale: AdminLocale,
  row: Record<string, unknown>,
  sharedMessages: readonly AdminMessage[] = [],
): TranslationIssue[] {
  const issues: TranslationIssue[] = [];
  for (const key of Object.keys(row)) {
    if (!Object.hasOwn(english, key)) issues.push({ key, issue: "unknown" });
  }
  for (const key of Object.keys(english) as AdminMessage[]) {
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
    const visibleText = message.replace(placeholders, "");
    if (/[{}]/.test(visibleText) || argumentNames(message).join(",") !== argumentNames(english[key]).join(",")) {
      issues.push({ key, issue: "placeholders" });
    }
    if (Array.from(visibleText).length > characterLimit(key)) {
      issues.push({ key, issue: "too-long" });
    }
    if (locale !== "en" && message === english[key] && !sharedMessages.includes(key)) {
      issues.push({ key, issue: "untranslated" });
    }
  }
  return issues;
}
