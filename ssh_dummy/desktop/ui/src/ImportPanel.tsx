// Skills and tools › Import (DESKTOP_PARITY §2.11, Phase 3 item 8): another agent's configuration
// and histories found on this machine (`externalAgentConfig/detect`, the home folder and the
// project's), ticked and imported by the server (`externalAgentConfig/import`, progress and
// completion as notifications), and the imports done before (`externalAgentConfig/import/readHistories`).
// What is written goes to `~/.ragon` and the project's own files, as the server decides.

import { useCallback, useEffect, useRef, useState } from "react";

import { useDesktopText } from "./i18n/desktop";
import { caveat, importedLine, itemKey, itemTitle, resultLines, shortPaths, startsTicked } from "./imports";
import type { ExternalAgentConfigImportHistory } from "./protocol/v2/ExternalAgentConfigImportHistory";
import type { ExternalAgentConfigImportTypeResult } from "./protocol/v2/ExternalAgentConfigImportTypeResult";
import type { ExternalAgentConfigMigrationItem } from "./protocol/v2/ExternalAgentConfigMigrationItem";
import { SwitchRow } from "./SettingRow";
import type { RpcClient } from "./rpc";
import type { Listen } from "./turns";

export function ImportPanel(props: { client: RpcClient; listen: Listen; cwd: string | null; notice: (error: unknown) => void; onImported: () => void }) {
  const { locale, text: t } = useDesktopText();
  const { client, listen, cwd, notice, onImported } = props;
  const [items, setItems] = useState<ExternalAgentConfigMigrationItem[] | null>(null);
  const [ticked, setTicked] = useState<Set<string>>(new Set());
  const [running, setRunning] = useState<string | null>(null);
  const [results, setResults] = useState<ExternalAgentConfigImportTypeResult[] | null>(null);
  const [history, setHistory] = useState<ExternalAgentConfigImportHistory[]>([]);

  const detect = useCallback(() => {
    setItems(null);
    client.request("externalAgentConfig/detect", { includeHome: true, cwds: cwd ? [cwd] : [] })
      .then((answer) => {
        const found = (answer as { items?: ExternalAgentConfigMigrationItem[] }).items ?? [];
        setItems(found);
        setTicked(new Set(found.filter(startsTicked).map(itemKey)));
      })
      .catch((error) => { setItems([]); notice(error); });
    client.request("externalAgentConfig/import/readHistories", undefined)
      .then((answer) => setHistory((answer as { data?: ExternalAgentConfigImportHistory[] }).data ?? []))
      .catch(() => setHistory([]));
  }, [client, cwd, notice]);
  useEffect(detect, [detect]);

  // Imports that ended, so one whose end came before the request's answer is not shown running for ever.
  const finished = useRef(new Set<string>());
  // The import's progress and its end, as the server reports them.
  useEffect(() => listen((notification) => {
    if (notification.method !== "externalAgentConfig/import/progress" && notification.method !== "externalAgentConfig/import/completed") return;
    if (running && notification.params.importId !== running) return;
    setResults(notification.params.itemTypeResults);
    if (notification.method === "externalAgentConfig/import/completed") {
      finished.current.add(notification.params.importId);
      setRunning(null);
      onImported();
      detect();
    }
  }), [listen, running, onImported, detect]);

  const start = async () => {
    const chosen = (items ?? []).filter((item) => ticked.has(itemKey(item)));
    if (!chosen.length) return;
    setResults(null);
    try {
      const answer = await client.request("externalAgentConfig/import", { migrationItems: chosen, providerId: "ragon_desktop" });
      const id = (answer as { importId?: string }).importId ?? "import";
      if (!finished.current.has(id)) setRunning(id);
    } catch (error) {
      notice(error);
    }
  };

  return (
    <div className="import-panel">
      <p className="dialog-note">{t("importNote")}</p>
      {items === null ? <p className="empty small">{t("looking")}</p> : items.length === 0 ? <p className="empty small">{t(cwd ? "nothingToImportProject" : "nothingToImport")}</p> : (
        <ul className="import-items" aria-label={t("importFound")}>
          {items.map((item) => {
            const key = itemKey(item);
            const note = caveat(item, locale);
            return (
              <li key={key}>
                <SwitchRow title={itemTitle(item, locale)} disabled={running !== null} checked={ticked.has(key)}
                  note={<span title={item.description}>{shortPaths(item.description)}{note ? ` ${note}` : ""}</span>}
                  onChange={(value) => setTicked((set) => {
                    const next = new Set(set);
                    if (value) next.add(key);
                    else next.delete(key);
                    return next;
                  })} />
              </li>
            );
          })}
        </ul>
      )}
      <div className="buttons">
        <button disabled={running !== null || !(items ?? []).some((item) => ticked.has(itemKey(item)))} onClick={() => void start()}>{running ? t("importing") : t("importTicked")}</button>
        <button disabled={running !== null} onClick={detect}>{t("lookAgain")}</button>
      </div>
      {results ? (
        <div className="notice import-results" role="status">{resultLines(results, locale).map((line) => <div key={line}>{line}</div>)}</div>
      ) : null}
      {history.length ? (
        <>
          <h3>{t("earlierImports")}</h3>
          <ul className="import-history">
            {history.slice(0, 10).map((entry) => (
              <li key={entry.importId}><time title={new Date(Number(entry.completedAtMs)).toLocaleString(locale ?? undefined)}>{new Date(Number(entry.completedAtMs)).toLocaleDateString(locale ?? undefined, { dateStyle: "medium" })}</time><span>{importedLine(entry.successes.length, entry.failures.length, locale)}</span></li>
            ))}
          </ul>
        </>
      ) : null}
    </div>
  );
}
