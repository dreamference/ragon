// English source for the Audit page. Keys are ready to move into the translation table in one step.
import { localized, msg } from "../../../i18n";
export const auditText = localized({
  title: "Audit",
  who: "Who", what: "Action", node: "Node", from: "From (YYYY-MM-DD)", to: "To (YYYY-MM-DD)",
  result: "Result", anyNode: "Any node", search: "Search", exportPeriod: "Export period",
  results: { any: "Any", ok: "Succeeded", failed: "Failed", refused: "Refused" },
  via: { page: "Page", key: "Admin API key", phone: "Phone approval" },
  columns: { when: "When", who: "Who", what: "Action", node: "Node", result: "Result", via: "From" },
  none: "No audit lines match.", count: (n: number) => msg("{n, plural, one {# line} other {# lines}}", { n }),
  badRange: "Enter both dates as YYYY-MM-DD, with From not after To.",
  failed: "The audit could not be read.", exported: (n: number, name: string) => msg("Saved {n} lines to {name}.", { n, name }),
  retention: "Lines older than 90 days are removed.",
} as const);
