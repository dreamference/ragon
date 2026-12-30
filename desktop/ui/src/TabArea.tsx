// The tab area beside the thread (DESKTOP_PARITY §2.1, §2.8): the strip of tabs (Review, files),
// the file tree on its left when shown (Ctrl+Shift+E), and the workspace layout (split, full,
// hidden). Every open tab stays mounted, the ones not in front hidden, so a review comment being
// written or a file's scroll survives a switch.

import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";

import { useDesktopText } from "./i18n/desktop";
import { Icon, type IconSize } from "./icons";
import { useDismiss } from "./SidebarParts";
import { stepTab, tabLabel, type WorkspaceTab } from "./tabs";
import { shortcutLabel } from "./keymap";

export interface TabAreaProps {
  tabs: WorkspaceTab[];
  active: string | null;
  onSelect: (key: string) => void;
  onClose: (key: string) => void;
  /** The file tree, when it is shown. */
  tree: ReactNode | null;
  treeShown: boolean;
  onToggleTree: (() => void) | null;
  workspaceLayout: "split" | "tabs" | "chat";
  setWorkspaceLayout: (layout: "split" | "tabs" | "chat") => void;
  render: (tab: WorkspaceTab) => ReactNode;
  onNewTab?: NewTabChoices;
}

/** New tab's menu (DESKTOP §16 B28): a terminal in the tab area, a preview; null for one this window cannot open. */
export interface NewTabChoices { terminal: (() => void) | null; preview: (() => void) | null }

/** The New tab button and its menu: in the tab area's strip, and in the header of a home screen, where no tab area is shown. */
export function NewTabMenu({ terminal, preview, iconSize = 14 }: NewTabChoices & { iconSize?: IconSize }) {
  const [open, setOpen] = useState(false);
  const ref = useDismiss(open, () => setOpen(false));
  const { text } = useDesktopText();
  const choices: ["Terminal" | "Preview", () => void][] = [];
  if (terminal) choices.push(["Terminal", terminal]);
  if (preview) choices.push(["Preview", preview]);
  if (!choices.length) return null;
  return (
    <span className="new-tab" ref={ref}>
      <button className="icon bar-action" aria-label={text("newTab")} aria-haspopup="menu" aria-expanded={open} title={text("newTab")} onClick={() => setOpen(!open)}><Icon name="plus" size={iconSize} /></button>
      {open ? (
        <span className="menu new-tab-menu" role="menu" onMouseLeave={() => setOpen(false)}>
          {choices.map(([label, run]) => (
            <button key={label} role="menuitem" onClick={() => { setOpen(false); run(); }}>
              <Icon name={label === "Terminal" ? "terminal" : "globe"} size={14} />
              <span>{label === "Preview" ? text("preview") : label}</span>
              {label === "Terminal" && shortcutLabel("terminal") ? <kbd className="menu-key">{shortcutLabel("terminal")}</kbd> : null}
            </button>
          ))}
        </span>
      ) : null}
    </span>
  );
}

export function TabArea(props: TabAreaProps) {
  const front = props.tabs.find((tab) => tab.key === props.active) ?? props.tabs[0] ?? null;
  const strip = useRef<HTMLSpanElement>(null);
  // The tab in front stays in sight when the strip scrolls.
  useEffect(() => {
    strip.current?.querySelector(".tab.selected")?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [front?.key, props.tabs.length]);
  const selectByKey = (event: KeyboardEvent<HTMLButtonElement>, key: string) => {
    let next: string | null;
    switch (event.key) {
      case "ArrowLeft": next = stepTab(props.tabs, key, -1); break;
      case "ArrowRight": next = stepTab(props.tabs, key, 1); break;
      case "Home": next = props.tabs[0]?.key ?? null; break;
      case "End": next = props.tabs[props.tabs.length - 1]?.key ?? null; break;
      default: return;
    }
    event.preventDefault();
    if (!next) return;
    const index = props.tabs.findIndex((tab) => tab.key === next);
    strip.current?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[index]?.focus();
    props.onSelect(next);
  };
  return (
    <aside className={`review-pane tab-area${props.tree ? " with-tree" : ""}`} aria-label={front ? tabLabel(front) : "Files"}>
      <header className="review-bar">
        {props.onToggleTree ? (
          <button className={`icon bar-action${props.treeShown ? " active" : ""}`} aria-pressed={props.treeShown} aria-label="File tree" title={`The file tree (${shortcutLabel("fileTree")})`} onClick={props.onToggleTree}><Icon name="folderTree" size={14} /></button>
        ) : null}
        <span className="tab-strip" role="tablist" aria-label="Side panel" ref={strip}>
          {props.tabs.map((tab) => {
            const label = tabLabel(tab);
            const selected = tab.key === front?.key;
            return (
              <span key={tab.key} className={`tab${selected ? " selected" : ""}`}
                onAuxClick={(event) => { if (event.button === 1) props.onClose(tab.key); }}>
                <button type="button" className="tab-button" role="tab" aria-selected={selected} tabIndex={selected ? 0 : -1}
                  title={tab.kind === "file" ? tab.path : tab.kind === "preview" ? tab.url : label} data-path={tab.kind === "file" ? tab.path : undefined}
                  onClick={() => props.onSelect(tab.key)} onKeyDown={(event) => selectByKey(event, tab.key)}>
                  <Icon name={tab.kind === "review" ? "fileDiff" : tab.kind === "preview" ? "globe" : tab.kind === "prs" ? "gitPullRequest" : tab.kind === "terminal" ? "terminal" : "file"} size={14} /> <span className="tab-label">{label}</span>
                </button>
                <button type="button" className="icon" aria-label={`Close the ${label} tab`} title={`Close (${shortcutLabel("closeTab")})`} onClick={() => props.onClose(tab.key)}><Icon name="x" size={12} /></button>
              </span>
            );
          })}
        </span>
        {props.onNewTab ? <NewTabMenu {...props.onNewTab} /> : null}
        <span className="spacer" />
        <span className="segmented layout-switch" role="radiogroup" aria-label="Layout">
          <button role="radio" aria-checked={props.workspaceLayout === "split"} className={props.workspaceLayout === "split" ? "selected" : ""} title={`Beside the chat (${shortcutLabel("cycleLayout")} cycles)`} onClick={() => props.setWorkspaceLayout("split")}>Split</button>
          <button role="radio" aria-checked={props.workspaceLayout === "tabs"} className={props.workspaceLayout === "tabs" ? "selected" : ""} title={`The tabs in full (${shortcutLabel("fullView")})`} onClick={() => props.setWorkspaceLayout("tabs")}>Full</button>
          <button role="radio" aria-checked={false} title={`Hide the tabs, keep them open (${shortcutLabel("chatTabsToggle")})`} onClick={() => props.setWorkspaceLayout("chat")}>Hide</button>
        </span>
      </header>
      <div className="tab-columns">
        {props.tree}
        <div className="tab-bodies">
          {props.tabs.map((tab) => (
            <div key={tab.key} className="tab-body" role="tabpanel" aria-label={tabLabel(tab)} hidden={tab.key !== front?.key}>{props.render(tab)}</div>
          ))}
          {props.tabs.length === 0 ? <p className="empty small">Open a file from the tree.</p> : null}
        </div>
      </div>
    </aside>
  );
}
