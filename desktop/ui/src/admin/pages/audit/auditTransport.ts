import { POLICY } from "../../../../../shared/policy";
import type { AdminTransport } from "../../transport";
import type { AuditLine, AuditQuery, AuditSource } from "./auditSource";

const results = ["ok", "failed", "refused", "cancelled"], vias = ["page", "key", "phone"];
const text = (value: unknown) => typeof value === "string";
function lines(answer: unknown): AuditLine[] {
  // The documented REST answer is `{ items }`; the Admin run answer is `{ events }` (or `{ items }` for the export).
  const body = (answer ?? {}) as { rows?: unknown; items?: unknown; events?: unknown };
  const rows = Array.isArray(answer) ? answer : [body.rows, body.items, body.events].find(Array.isArray);
  if (!Array.isArray(rows)) throw new Error("audit");
  return rows.map(entry => {
    // A documented event names the operation as `action`; the page's line calls it `what`.
    const line = (entry && typeof entry === "object" ? { ...entry, what: (entry as Record<string, unknown>).what ?? (entry as Record<string, unknown>).action } : entry) as Record<string, unknown>;
    if (!entry || !["when", "who", "what", "node"].every(key => text(line[key]))
      || !results.includes(line.result as string) || !vias.includes(line.via as string)) throw new Error("audit");
    const { when, who, what, node, result, via } = line as unknown as AuditLine;
    return { when, who, what, node, result, via };
  });
}

/** The real source: the catalogue's `audit.search` and `audit.export`, sent through the shell's admin transport to one node. */
export function transportAudit(transport: AdminTransport, node: string): AuditSource {
  return {
    nodes: transport.nodes.map(({ id, name }) => ({ id, name })),
    async search(query: AuditQuery) {
      const args: Record<string, string> = { from: query.from, to: query.to, result: query.result };
      if (query.who) args.who = query.who;
      const action = query.action;
      const fragment = action && !Object.hasOwn(POLICY.adminActions.actions, action) ? action : undefined;
      if (action && !fragment) args.action = action;
      if (query.node) args.node = query.node;
      const rows = lines(await transport.read(node, "audit.search", args));
      return fragment ? rows.filter(row => row.what.includes(fragment)) : rows;
    },
    async exportLines(from, to) { return lines(await transport.read(node, "audit.export", { from, to })); },
  };
}

/** Hands one file to the browser as a download. */
export function downloadFile(name: string, text: string) {
  const url = URL.createObjectURL(new Blob([text], { type: name.endsWith(".csv") ? "text/csv;charset=utf-8" : "application/x-ndjson" }));
  const link = document.createElement("a");
  link.href = url; link.download = name; link.click();
  URL.revokeObjectURL(url);
}
