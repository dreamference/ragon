// The chat header's "…" button and its menu (chatMenuItems.ts, spec R23). Entries open by click, the
// arrow keys move, Escape and a click outside close; a submenu opens beside its entry.
import { useEffect, useRef, useState } from "react";

import type { ChatMenuEntry } from "./chatMenuItems";
import { Icon } from "./icons";

export function ChatMenu(props: { entries: ChatMenuEntry[]; keyOf: (action: string) => string }) {
  const [open, setOpen] = useState(false);
  const [sub, setSub] = useState<string | null>(null);
  const box = useRef<HTMLSpanElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!open) return;
    const away = (event: MouseEvent) => {
      if (!box.current?.contains(event.target as Node)) setOpen(false);
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpen(false);
    };
    window.addEventListener("mousedown", away, true);
    window.addEventListener("keydown", escape, true);
    return () => {
      window.removeEventListener("mousedown", away, true);
      window.removeEventListener("keydown", escape, true);
    };
  }, [open]);
  useEffect(() => {
    if (open) box.current?.querySelector<HTMLButtonElement>('[role="menuitem"]')?.focus();
    else setSub(null);
  }, [open]);
  const close = () => setOpen(false);
  const choose = (entry: ChatMenuEntry) => {
    if (entry.children) return setSub(sub === entry.id ? null : entry.id);
    close();
    entry.run?.(trigger.current);
  };
  const onKeyDown = (event: React.KeyboardEvent) => {
    if (event.key === "Escape") {
      event.stopPropagation();
      close();
      return;
    }
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    event.preventDefault();
    const items = [...(event.currentTarget as HTMLElement).querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
    const at = items.indexOf(document.activeElement as HTMLButtonElement);
    items[(at + (event.key === "ArrowDown" ? 1 : -1) + items.length) % items.length]?.focus();
  };
  return (
    <span className="menu-anchor chat-menu" ref={box}>
      <button ref={trigger} className="icon bar-action" title="Chat actions" aria-label="More" aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(!open)}><Icon name="more" size={16} /></button>
      {open ? (
        <div className="menu chat-actions" role="menu" aria-label="Chat actions" onKeyDown={onKeyDown}>
          {props.entries.map((entry) => {
            const key = entry.action ? props.keyOf(entry.action) : "";
            return (
              <div key={entry.id} className="chat-menu-entry" style={{ display: "contents" }}>
                {entry.separator ? <hr role="separator" className="chat-menu-sep" /> : null}
                <button role="menuitem" className={entry.danger ? "danger-item" : ""} aria-haspopup={entry.children ? "menu" : undefined} aria-expanded={entry.children ? sub === entry.id : undefined}
                  onClick={() => choose(entry)}>
                  <span>{entry.label}</span>
                  {key ? <kbd>{key}</kbd> : null}
                  {entry.children ? <Icon name="chevronRight" size={12} /> : null}
                </button>
                {entry.children && sub === entry.id ? (
                  <div className="chat-submenu" role="menu" aria-label={entry.label}>
                    {entry.children.map((child) => <button key={child.id} role="menuitem" onClick={() => choose(child)}><span>{child.label}</span></button>)}
                  </div>
                ) : null}
              </div>
            );
          })}
        </div>
      ) : null}
    </span>
  );
}
