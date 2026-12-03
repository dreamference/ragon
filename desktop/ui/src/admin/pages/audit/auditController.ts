import { auditText as t } from "./auditText";
import { exportName, exportText, validRange, type AuditLine, type AuditQuery, type AuditSource } from "./auditSource";
export type { AuditLine, AuditQuery, AuditSource };

/** What the page's two buttons do, apart from rendering: the tests drive these. */
export function auditController(source: AuditSource, save: (name: string, text: string) => void) {
  return {
    async search(query: AuditQuery): Promise<{ lines?: AuditLine[]; note: string }> {
      if (!validRange(query.from, query.to)) return { note: t.badRange };
      try { return { lines: await source.search(query), note: "" }; } catch { return { note: t.failed }; }
    },
    async exportPeriod(query: AuditQuery): Promise<{ note: string }> {
      if (!validRange(query.from, query.to)) return { note: t.badRange };
      try {
        const found = await source.exportLines(query.from, query.to);
        const name = exportName(query.from, query.to);
        save(name, exportText(found));
        return { note: t.exported(found.length, name) };
      } catch { return { note: t.failed }; }
    },
  };
}
