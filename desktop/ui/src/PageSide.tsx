// The sidebar while a page (Customize, Scheduled) fills the main column: the page draws its own rows into the
// place the app gives it (`host`), so what the page read from the server is read once. The chats stay mounted
// behind it, and come back when the page closes. Without a place (Settings' embedded panes, a pop-out) nothing is drawn.

import type { ReactNode } from "react";
import { createPortal } from "react-dom";

import { Icon, type IconName } from "./icons";

export function PageSide(props: { host: HTMLElement | null | undefined; title: string; children: ReactNode }) {
  return props.host ? createPortal(<nav className="page-side" aria-label={`${props.title} sidebar`}><h2 className="page-side-title">{props.title}</h2>{props.children}</nav>, props.host) : null;
}

/** One entry of a page's list: its icon, its name and, where it says more, a second line. */
export function PageSideEntry(props: { icon: IconName; name: string; line?: string; onClick: () => void }) {
  return (
    <button className="nav-row page-side-entry" title={props.line ? `${props.name}\n${props.line}` : props.name} onClick={props.onClick}>
      <Icon name={props.icon} size={16} />
      <span className="page-side-text"><span className="page-side-name">{props.name}</span>{props.line ? <span className="page-side-line">{props.line}</span> : null}</span>
    </button>
  );
}
