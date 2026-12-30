// The command menu (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §2.1; Ctrl+K or Ctrl+Shift+P):
// commands, threads, projects and settings pages in one list, filtered as you type, Enter runs
// the highlighted one.

import { isImeKey } from "./ime";
import { useEffect, useMemo, useRef, useState } from "react";

import { useDesktopText } from "./i18n/desktop";
import type { DesktopMessage } from "./i18n/desktopMessages";
import { filterEntries, type MenuEntry } from "./shell";

const KIND_TEXT: Record<MenuEntry["kind"], DesktopMessage> = { command: "command", thread: "chat", project: "project", settings: "settings" };

export function CommandMenu(props: { entries: MenuEntry[]; onRun: (entry: MenuEntry) => void; onClose: () => void }) {
  const { text } = useDesktopText();
  const [query, setQuery] = useState("");
  const [highlight, setHighlight] = useState(0);
  const list = useRef<HTMLUListElement>(null);
  const shown = useMemo(() => filterEntries(props.entries, query).slice(0, 60), [props.entries, query]);
  useEffect(() => setHighlight(0), [query]);
  useEffect(() => {
    list.current?.querySelector(".selected")?.scrollIntoView({ block: "nearest" });
  }, [highlight]);
  const run = (entry: MenuEntry | undefined) => {
    if (!entry) return;
    props.onClose();
    props.onRun(entry);
  };
  return (
    <div className="dialog-backdrop command-backdrop" onClick={props.onClose}>
      <section className="dialog command-menu" role="dialog" aria-label={text("commandMenu")} onClick={(event) => event.stopPropagation()}>
        <input autoFocus value={query} placeholder={text("commandMenuHint")} aria-label={text("command")}
          onChange={(event) => setQuery(event.target.value)}
          onKeyDown={(event) => {
            if (isImeKey(event.nativeEvent)) return;
            if (event.key === "ArrowDown" || event.key === "ArrowUp") {
              event.preventDefault();
              setHighlight((index) => (shown.length ? (index + (event.key === "ArrowDown" ? 1 : shown.length - 1)) % shown.length : 0));
            } else if (event.key === "Enter") {
              event.preventDefault();
              run(shown[highlight]);
            } else if (event.key === "Escape") {
              event.preventDefault();
              props.onClose();
            }
          }} />
        <ul ref={list} role="listbox" aria-label={text("results")}>
          {shown.length === 0 ? <li className="empty small">{text("noMatches")}</li> : null}
          {shown.map((entry, index) => (
            <li key={`${entry.kind}:${entry.id}`} role="option" aria-selected={index === highlight} className={index === highlight ? "selected" : ""}
              onMouseEnter={() => setHighlight(index)} onMouseDown={(event) => { event.preventDefault(); run(entry); }}>
              <span className={`kind ${entry.kind}`}>{text(KIND_TEXT[entry.kind])}</span>
              <span className="command-label">{entry.label}</span>
              <span className="command-detail">{entry.detail}</span>
              {entry.shortcut ? <kbd>{entry.shortcut}</kbd> : null}
            </li>
          ))}
        </ul>
      </section>
    </div>
  );
}
