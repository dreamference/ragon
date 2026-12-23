// The settings page's one row shape (app-UI spec U43-U61, owner rules 7, 15 and 21): a title and a one-line
// description at the left, the control at the right, rows stacked in a card with a thin line between them.
// Every control keeps its own accessible name (an aria-label); the row's text only describes it.

import type { ReactNode } from "react";

/** A titled group of rows: the card Codex draws round them, drawn here. `legend` names the group without adding a heading. */
export function SettingCard({ title, legend, className, children }: { title?: string; legend?: string; className?: string; children: ReactNode }) {
  return (
    <fieldset className={className ? `setting-card ${className}` : "setting-card"} aria-label={title}>
      {legend ? <legend className="setting-card-title">{legend}</legend> : null}
      {title ? <h4 className="setting-card-title">{title}</h4> : null}
      <div className="setting-rows">{children}</div>
    </fieldset>
  );
}

/** One setting: its title and a one-line description at the left, its control at the right. */
export function SettingRow({ title, note, children, stacked }: { title: string; note?: ReactNode; children?: ReactNode; stacked?: boolean }) {
  return (
    <div className={stacked ? "setting-row stacked" : "setting-row"}>
      <div className="setting-text">
        <span className="setting-title">{title}</span>
        {note ? <span className="setting-note">{note}</span> : null}
      </div>
      {children ? <div className="setting-control">{children}</div> : null}
    </div>
  );
}

/** A switch row: the checkbox is the control (named by `title`), drawn as a switch. */
export function SwitchRow({ title, note, checked, onChange, disabled }: { title: string; note?: ReactNode; checked: boolean; onChange: (value: boolean) => void; disabled?: boolean }) {
  return (
    <SettingRow title={title} note={note}>
      <input type="checkbox" className="switch" aria-label={title} checked={checked} disabled={disabled} onChange={(event) => onChange(event.target.checked)} />
    </SettingRow>
  );
}
