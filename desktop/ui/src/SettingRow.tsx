// The settings page's one row shape (app-UI spec U43-U61, owner rules 7, 15 and 21): a title and a one-line
// description at the left, the control at the right, rows stacked in a card with a thin line between them.
// Every control keeps its own accessible name (an aria-label); the row's text only describes it.

import { useId, type ReactNode } from "react";

/** A titled group of rows: the card Codex draws round them, drawn here. `legend` names the group without adding a heading; `action` stands at the end of the title's line. */
export function SettingCard({ title, legend, action, className, children }: { title?: string; legend?: string; action?: ReactNode; className?: string; children: ReactNode }) {
  return (
    <fieldset className={className ? `setting-card ${className}` : "setting-card"} aria-label={title}>
      {legend ? <legend className="setting-card-title">{legend}</legend> : null}
      {title ? <div className="card-head"><h4 className="setting-card-title">{title}</h4>{action}</div> : null}
      <div className="setting-rows">{children}</div>
    </fieldset>
  );
}

/** One setting: its title and a one-line description at the left, its control at the right. */
export function SettingRow({ title, note, noteId, children, stacked }: { title: string; note?: ReactNode; noteId?: string; children?: ReactNode; stacked?: boolean }) {
  return (
    <div className={stacked ? "setting-row stacked" : "setting-row"}>
      <div className="setting-text">
        <span className="setting-title">{title}</span>
        {note ? <span id={noteId} className="setting-note">{note}</span> : null}
      </div>
      {children ? <div className="setting-control">{children}</div> : null}
    </div>
  );
}

/** A switch row: the checkbox is the control (named by `title`), drawn as a switch. */
export function SwitchRow({ title, note, checked, onChange, disabled }: { title: string; note?: ReactNode; checked: boolean; onChange: (value: boolean) => void; disabled?: boolean }) {
  const noteId = useId();
  return (
    <SettingRow title={title} note={note} noteId={note ? noteId : undefined}>
      <input type="checkbox" className="switch" aria-label={title} aria-describedby={note ? noteId : undefined} checked={checked} disabled={disabled} onChange={(event) => onChange(event.target.checked)} />
    </SettingRow>
  );
}
