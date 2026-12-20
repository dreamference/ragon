// English source for the Audit page. Keys are ready to move into the translation table in one step.
import { localized, msg } from "../../../i18n";
export const auditText = localized({
  title: "Audit",
  who: "Who", what: "Action", node: "Node", from: "From (UTC)", to: "To (UTC)",
  result: "Result", anyNode: "Any node", search: "Search", exportPeriod: "Export all events in period…",
  exportResults: "Export these results", applied: "Applied filters", any: "Any",
  stale: "These results are stale. The latest search failed.", cancelled: "Cancelled",
  periodScope: (from: string, to: string) => msg("All actors, actions, nodes and outcomes from {from} through {to} (UTC).", { from, to }),
  results: { any: "Any", ok: "Succeeded", failed: "Failed", refused: "Refused" },
  via: { page: "Page", key: "Admin API key", phone: "Phone approval" },
  columns: { when: "When", who: "Who", what: "Action", node: "Node", result: "Result", via: "From" },
  none: "No audit lines match.", count: (n: number) => msg("{n, plural, one {# line} other {# lines}}", { n }),
  resultsToolbar: "Audit result controls",
  filterResults: "Filter results",
  filterPlaceholder: "Who, action, node or result",
  clearFilters: "Clear filters",
  noFilteredResults: "No loaded audit lines match this filter.",
  showingCount: (start: number, end: number, matching: number, total: number) =>
    matching === 0
      ? msg("0 of {total, plural, one {# line} other {# lines}}", { total })
      : start === 1 && end === matching && matching === total
        ? msg("{total, plural, one {# line} other {# lines}}", { total })
        : start === 1 && end === matching
          ? msg("Showing {matching} of {total, plural, one {# line} other {# lines}}", { matching, total })
          : msg("Showing {start}–{end} of {matching, plural, one {# line} other {# lines}}", { start, end, matching }),
  badRange: "Enter both dates as YYYY-MM-DD, with From not after To.",
  failed: "The audit could not be read.", exported: (n: number, name: string) => msg("Saved {n} lines to {name}.", { n, name }),
  retention: "Lines older than 90 days are removed.",
} as const);
