// Importing another agent's configuration and histories (DESKTOP_PARITY §2.11, Phase 3 item 8),
// through the server's `externalAgentConfig/detect|import|import/readHistories`: what was found,
// in words, which items are ticked to begin with, and what an import did.

import type { AdminLocale } from "./i18n";
import { desktopLabel, desktopLine } from "./i18n/desktop";
import type { DesktopMessage } from "./i18n/desktopMessages";
import type { ExternalAgentConfigImportTypeResult } from "./protocol/v2/ExternalAgentConfigImportTypeResult";
import type { ExternalAgentConfigMigrationItem } from "./protocol/v2/ExternalAgentConfigMigrationItem";
import type { ExternalAgentConfigMigrationItemType } from "./protocol/v2/ExternalAgentConfigMigrationItemType";

const TYPE_LABELS: Record<ExternalAgentConfigMigrationItemType, DesktopMessage> = {
  AGENTS_MD: "importInstructions",
  CONFIG: "settings",
  SKILLS: "importSkills",
  PLUGINS: "importPlugins",
  MCP_SERVER_CONFIG: "importMcp",
  SUBAGENTS: "importSubagents",
  HOOKS: "pageHooks",
  COMMANDS: "importCommands",
  MEMORY: "memoryCard",
  SESSIONS: "importSessions",
};

/** What an item holds, in words; a kind this app does not know keeps the server's name. */
export function typeLabel(type: ExternalAgentConfigMigrationItemType, locale: AdminLocale | null = null): string {
  return TYPE_LABELS[type] ? desktopLabel(TYPE_LABELS[type], locale) : type;
}

/**
 * What to know before importing an item: plugins are fetched from their marketplaces over the
 * network (git, npm), and while airgapped is on the app leaves them out of an import
 * (ragon-rs/web/policy.json, `airgappedRefusedImportItems`; the vendor's catalogue stays closed,
 * patch 0015).
 */
export function caveat(item: Pick<ExternalAgentConfigMigrationItem, "itemType">, locale: AdminLocale | null = null): string | null {
  return item.itemType === "PLUGINS" ? desktopLabel("importPluginsNote", locale) : null;
}

/** Ticked to begin with: everything cheap and local, so not past sessions (they can be many) or plugins (fetched). */
export function startsTicked(item: Pick<ExternalAgentConfigMigrationItem, "itemType">): boolean {
  return item.itemType !== "SESSIONS" && item.itemType !== "PLUGINS";
}

/** What an item holds and where it applies: every project (the home folder's), or one project. */
export function itemTitle(item: Pick<ExternalAgentConfigMigrationItem, "itemType" | "cwd">, locale: AdminLocale | null = null): string {
  const kind = typeLabel(item.itemType, locale);
  return item.cwd ? desktopLine("importFor", locale, { kind, project: item.cwd.split(/[\\/]/).filter(Boolean).pop() ?? item.cwd }) : desktopLine("importForAll", locale, { kind });
}

/** A description without its long paths: each absolute path by its last two parts (`.claude/skills`); the row's tooltip has it whole. */
export function shortPaths(text: string): string {
  return text.replace(/(^|[^\w:/\\.~-])((?:~|[A-Za-z]:)?(?:[\\/][^\s\\/,;:()"'`]+){3,})/g,
    (_, prefix: string, path: string) => prefix + path.split(/[\\/]/).slice(-2).join("/"));
}

/** "3 imported", or "3 imported, 1 failed". */
export function importedLine(n: number, failed: number, locale: AdminLocale | null): string {
  return failed ? desktopLine("importedFailed", locale, { n, failed }) : desktopLine("importedCount", locale, { n });
}

/** An import's results in one line per kind: "Skills: 3 imported, 1 failed (…)". */
export function resultLines(results: ExternalAgentConfigImportTypeResult[], locale: AdminLocale | null = null): string[] {
  return results.map((result) => {
    return `${typeLabel(result.itemType, locale)}: ${importedLine(result.successes.length, result.failures.length, locale)}${result.failures.length ? ` (${result.failures[0].message})` : ""}`;
  });
}

/** A stable key for an item in the list. */
export function itemKey(item: ExternalAgentConfigMigrationItem): string {
  return `${item.itemType}|${item.cwd ?? ""}|${item.description}`;
}
