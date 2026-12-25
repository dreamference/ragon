/** The seam the Audit page reads through: the admin API's `audit.search` and `audit.export` (read, class 1). */
export type AuditResult = "ok" | "failed" | "refused";
export type AuditVia = "page" | "key" | "phone";
export interface AuditLine { when: string; who: string; what: string; node: string; result: AuditResult | "cancelled"; via: AuditVia }
export interface AuditQuery { who?: string; action?: string; node?: string; from: string; to: string; result: AuditResult | "any" }
export interface AuditSource {
  nodes: { id: string; name: string }[];
  search(query: AuditQuery): Promise<AuditLine[]>;
  exportLines(from: string, to: string): Promise<AuditLine[]>;
}

const day = /^\d{4}-\d{2}-\d{2}$/;
/** Both ends are dates and From is not after To (the stricter reading: no open ends). */
export const validRange = (from: string, to: string) =>
  day.test(from) && day.test(to) && !Number.isNaN(Date.parse(from)) && !Number.isNaN(Date.parse(to)) && from <= to;

export const matches = (line: AuditLine, query: AuditQuery) => {
  const date = line.when.slice(0, 10);
  return date >= query.from && date <= query.to
    && (!query.who || line.who === query.who)
    && (!query.action || line.what.includes(query.action))
    && (!query.node || line.node === query.node)
    && (query.result === "any" || line.result === query.result);
};

/** The file the admin keeps: one JSON object per line, in the audit's own order. Never anything but the six fields. */
export function exportText(lines: AuditLine[]): string {
  return lines.map(({ when, who, what, node, result, via }) => JSON.stringify({ when, who, what, node, result, via })).join("\n") + (lines.length ? "\n" : "");
}
export const exportName = (from: string, to: string) => `admin-audit-${from}_${to}.jsonl`;

/** In-memory audit with a fixed set of sample lines: no clock, no I/O. */
export function mockAudit(): AuditSource {
  const lines: AuditLine[] = [
    { when: "2026-12-01T09:00:00Z", who: "sample-admin", what: "server.stop", node: "primary", result: "ok", via: "page" },
    { when: "2026-12-01T10:30:00Z", who: "sample-admin", what: "node.user.reset", node: "primary", result: "refused", via: "page" },
    { when: "2026-12-02T08:15:00Z", who: "sample-key", what: "status", node: "member", result: "ok", via: "key" },
    { when: "2026-12-02T21:45:00Z", who: "sample-admin", what: "node.user.invite", node: "member", result: "failed", via: "phone" },
  ];
  return {
    nodes: [{ id: "primary", name: "Primary" }, { id: "member", name: "Member" }],
    search: async query => lines.filter(line => matches(line, query)),
    exportLines: async (from, to) => lines.filter(line => matches(line, { from, to, result: "any" })),
  };
}
