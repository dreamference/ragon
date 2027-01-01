// The navigation furniture of the window (APP_UI_MATCH stage 2: R11-R14, R26): the icon rail with its
// More menu and the avatar menu, the sidebar header (mode switch, bell, search), the activity view
// that takes the sidebar's body, the search palette, and the sidebar foot (node status, air-gapped
// mark). Drawn here, wired in App.tsx.

import { Fragment, useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";

import { useDesktopText } from "./i18n/desktop";
import type { DesktopMessage } from "./i18n/desktopMessages";
import { STATE_LABELS, type AttentionEntry } from "./attention";
import { Icon, type IconName } from "./icons";
import type { Thread } from "./protocol/v2/Thread";

/** A place that can sit on the rail or in its More menu. */
export interface Space {
  id: string;
  label: string;
  icon: IconName;
  open: () => void;
  badge?: number;
  /** The More menu's group: places of the app first, then "code"; a line separates groups. */
  group?: "code";
}

/** What the Show menu of the activity view lists (C102): each section is on or off. */
export const ACTIVITY_SECTIONS = [
  { id: "priority", label: "Priority section" },
  { id: "pinned", label: "Pinned" },
  { id: "scheduled", label: "Scheduled" },
] as const;

/** Whether `id` is shown: the preference holds the hidden sections, so a new section shows by default. */
export const sectionShown = (hidden: readonly string[], id: string) => !hidden.includes(id);

/** Closes a menu on a click outside it or on Escape. */
export function useDismiss(open: boolean, close: () => void, escape: () => void = close) {
  const ref = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (!open) return;
    const down = (event: MouseEvent) => { if (!ref.current?.contains(event.target as Node)) close(); };
    const key = (event: KeyboardEvent) => { if (event.key === "Escape") { event.preventDefault(); escape(); } };
    document.addEventListener("mousedown", down);
    document.addEventListener("keydown", key);
    return () => {
      document.removeEventListener("mousedown", down);
      document.removeEventListener("keydown", key);
    };
  }, [open, close, escape]);
  return ref;
}

export function SpaceRail(props: { spaces: Space[]; pinned: string[]; onPin: (id: string) => void; onHome: () => void; onScheduled: () => void; onCustomize: () => void; onReview?: () => void; reviewActive?: boolean; scheduledBadge: number; avatar: ReactNode; homeActive: boolean; scheduledActive?: boolean; customizeActive?: boolean }) {
  const { text, shared } = useDesktopText();
  const [more, setMore] = useState(false);
  const ref = useDismiss(more, () => setMore(false));
  const onRail = props.spaces.filter((space) => props.pinned.includes(space.id));
  const button = (label: string, icon: IconName, run: () => void, extra?: { active?: boolean; badge?: number }) => (
    <button key={label} className={`rail-button${extra?.active ? " active" : ""}`} aria-label={label} aria-current={extra?.active ? "page" : undefined} onClick={run}>
      <Icon name={icon} size={20} />
      {extra?.badge ? <span className="rail-badge" aria-label={`${extra.badge} new`}>{extra.badge}</span> : null}
      <span role="tooltip" className="tip">{label}</span>
    </button>
  );
  return (
    <nav className="rail" aria-label={text("spaces")}>
      {button(text("home"), "house", props.onHome, { active: props.homeActive })}
      {button(text("scheduled"), "clock", props.onScheduled, { badge: props.scheduledBadge, active: props.scheduledActive })}
      {button(text("customize"), "plug", props.onCustomize, { active: props.customizeActive })}
      <span className="menu-anchor rail-more" ref={ref}>
        <button className="rail-button" aria-label={shared("admin.dashboard.dashboardText.more")} aria-haspopup="menu" aria-expanded={more} onClick={() => setMore(!more)}><Icon name="more" size={20} />{more ? null : <span role="tooltip" className="tip">{shared("admin.dashboard.dashboardText.more")}</span>}</button>
        {more ? (
          <span className="menu rail-menu" role="menu" aria-label={shared("admin.dashboard.dashboardText.more")}>
            <span className="menu-label" role="presentation">{text("spaces")}</span>
            {props.spaces.map((space, index) => {
              const pinned = props.pinned.includes(space.id);
              return (
                <Fragment key={space.id}>
                  {index > 0 && props.spaces[index - 1].group !== space.group ? <hr className="chat-menu-sep" /> : null}
                  <span className="menu-row" role="presentation">
                    <button role="menuitem" onClick={() => { setMore(false); space.open(); }}><Icon name={space.icon} size={14} />{space.label}{space.badge ? <span className="count">{space.badge}</span> : null}
                      <span className="row-end" aria-hidden="true"><Icon name={pinned ? "check" : "chevronRight"} size={16} /></span></button>
                    <button className="icon pin-space" aria-label={text(pinned ? "unpin" : "pin")} aria-pressed={pinned} title={pinned ? `Unpin ${space.label} from the rail` : `Pin ${space.label} to the rail`}
                      onClick={() => props.onPin(space.id)}><Icon name="pin" size={16} /></button>
                  </span>
                </Fragment>
              );
            })}
          </span>
        ) : null}
      </span>
      <span className="rail-line" role="separator" />
      {props.onReview ? button("Code review", "fileDiff", props.onReview, { active: props.reviewActive }) : null}
      {onRail.map((space) => button(space.label, space.icon, space.open, { badge: space.badge }))}
      <span className="rail-spacer" />
      {props.avatar}
    </nav>
  );
}

export function AvatarMenu(props: {
  initial: string;
  /** Who is signed in, or that nobody is. */
  name: string;
  /** The quieter second line: how they are signed in; null when there is nothing to add. */
  line: string | null;
  /** The one primary and its fingerprint; null while none is known. */
  primary?: string | null;
  settingsKey: string;
  shortcutsKey: string;
  onSettings: () => void;
  onShortcuts: () => void;
  onWhatsNew: () => void;
  onGuide: () => void;
  /** Offered while the primary does not answer: another one in its place. */
  onElsewhere?: { label: string; open: () => void } | null;
  /** Null when there is nothing to log out of. */
  onLogOut: (() => void) | null;
  busy?: boolean;
  label: string;
  /** The theme switch of the profile menu (owner answer 16): light by default, dark one click away. */
  shownTheme?: "light" | "dark";
  onToggleTheme?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const { text, shared, locale } = useDesktopText();
  /** English keeps this menu's own small letters; the Help menu's texts are the same words in every other language. */
  const menuText = (key: DesktopMessage, english: string) => (locale && locale !== "en" ? text(key) : english);
  const [help, setHelp] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const helpTrigger = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLSpanElement>(null);
  const submenu = useRef<HTMLSpanElement>(null);
  const close = () => { setOpen(false); setHelp(false); };
  const closeHelp = () => { setHelp(false); helpTrigger.current?.focus(); };
  const ref = useDismiss(open, close, () => {
    if (help) closeHelp();
    else { close(); trigger.current?.focus(); }
  });
  useEffect(() => { if (open) menu.current?.querySelector<HTMLButtonElement>('[role="menuitem"]')?.focus(); }, [open]);
  useEffect(() => { if (help) submenu.current?.querySelector<HTMLButtonElement>('[role="menuitem"]')?.focus(); }, [help]);
  const done = (run: () => void) => () => { close(); run(); };

  function move(event: ReactKeyboardEvent<HTMLSpanElement>) {
    if (!(event.target instanceof HTMLElement)) return;
    const group = event.target.closest('[role="menu"]');
    if (!group) return;
    if (event.key === "ArrowRight" && event.target === helpTrigger.current && !help) {
      event.preventDefault();
      setHelp(true);
      return;
    }
    if (event.key === "ArrowLeft" && group === submenu.current) {
      event.preventDefault();
      closeHelp();
      return;
    }
    const items = [...group.querySelectorAll<HTMLButtonElement>('button[role="menuitem"]:not(:disabled)')]
      .filter((item) => item.closest('[role="menu"]') === group);
    const index = items.indexOf(document.activeElement as HTMLButtonElement);
    const count = items.length;
    const next = event.key === "Home" ? 0 : event.key === "End" ? count - 1
      : event.key === "ArrowDown" ? (index + 1) % count : event.key === "ArrowUp" ? (index + count - 1) % count : null;
    if (next !== null) {
      event.preventDefault();
      items[next]?.focus();
    }
  }
  return (
    <span className="menu-anchor avatar-anchor" ref={ref}>
      <button ref={trigger} className="rail-button avatar-button" aria-label={props.label} aria-haspopup="menu" aria-expanded={open} onClick={() => open ? close() : setOpen(true)}>
        <span className="avatar" aria-hidden="true">{props.initial}</span>
        {open ? null : <span role="tooltip" className="tip">{props.label}</span>}
      </button>
      {open ? (
        <span ref={menu} className="menu avatar-menu" role="menu" aria-label={props.label} onKeyDown={move}>
          <span className="menu-line account-head" role="presentation">
            <span className="avatar" aria-hidden="true">{props.initial}</span>
            <span className="account-name">{props.name}</span>
            {props.line ? <span className="account-detail">{props.line}</span> : null}
            {props.primary ? <span className="account-detail account-primary">{props.primary}</span> : null}
          </span>
          <button role="menuitem" onClick={done(props.onSettings)}><Icon name="settings" size={16} />{shared("admin.shell.areas.settings")}<span className="menu-key">{props.settingsKey}</span></button>
          {props.onToggleTheme ? <button role="menuitem" onClick={done(props.onToggleTheme)}><Icon name={props.shownTheme === "dark" ? "sun" : "moon"} size={16} />{props.shownTheme === "dark" ? text("lightTheme") : text("darkTheme")}</button> : null}
          <hr className="chat-menu-sep" />
          <span className="menu-anchor" role="presentation">
            <button ref={helpTrigger} role="menuitem" aria-haspopup="menu" aria-expanded={help} onClick={() => help ? closeHelp() : setHelp(true)}><Icon name="info" size={16} />{text("menuHelp")}<span className="menu-key">{props.shortcutsKey}<Icon name="chevronRight" size={12} /></span></button>
            {help ? (
              <span ref={submenu} className="menu submenu" role="menu" aria-label={text("menuHelp")}>
                <button role="menuitem" onClick={done(props.onWhatsNew)}><Icon name="bell" size={16} />{menuText("whatsNew", "What's new")}</button>
                <button role="menuitem" onClick={done(props.onShortcuts)}><Icon name="keyboard" size={16} />{menuText("keyboardShortcuts", "Keyboard shortcuts")}<span className="menu-key">{props.shortcutsKey}</span></button>
                <button role="menuitem" onClick={done(props.onGuide)}><Icon name="file" size={16} />{text("userGuide")}</button>
              </span>
            ) : null}
          </span>
          {props.onElsewhere ? <button role="menuitem" onClick={done(props.onElsewhere.open)}><Icon name="globe" size={16} />{props.onElsewhere.label}</button> : null}
          {props.onLogOut ? <button role="menuitem" disabled={props.busy} onClick={done(props.onLogOut)}><Icon name="logOut" size={16} />{menuText("logOut", "Log out")}{props.line ? <span className="menu-key">{props.line}</span> : null}</button> : null}
        </span>
      ) : null}
    </span>
  );
}

/** The mode switch where Codex has its product switch: Ask and Work, the current one named and checked. */
export function ModeSwitch(props: { view: "ask" | "work"; onPick: (view: "ask" | "work") => void; keys: { ask: string; work: string } }) {
  const [open, setOpen] = useState(false);
  const ref = useDismiss(open, () => setOpen(false));
  const { shared } = useDesktopText();
  const ask = shared("admin.shell.en.ask");
  const work = shared("admin.shell.en.work");
  const mode = shared("admin.signin.mode");
  const entry = (view: "ask" | "work", label: string) => (
    <button role="menuitemradio" aria-checked={props.view === view} onClick={() => { setOpen(false); props.onPick(view); }}>
      <Icon name={view === "ask" ? "messageSquare" : "squarePen"} size={16} />{label}<span className="menu-key">{props.keys[view]}</span><span className="check">{props.view === view ? <Icon name="check" size={16} /> : null}</span>
    </button>
  );
  return (
    <span className="menu-anchor mode-switch" ref={ref}>
      <button className="mode-button" aria-label={mode} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(!open)}>
        {props.view === "ask" ? ask : work}<Icon name="chevronDown" size={14} />
      </button>
      {open ? <span className="menu" role="menu" aria-label={mode}>{entry("ask", ask)}{entry("work", work)}</span> : null}
    </span>
  );
}

/** How long the pointer rests on a chat's row before its card opens, in milliseconds. */
export const PREVIEW_DELAY = 400;

/**
 * The card beside a chat's row while the pointer rests on it: the whole name, how long ago the chat changed, and
 * where it is. Drawn over the window, since the list it belongs to scrolls and cuts off what leaves it.
 */
export function RowPreview(props: { title: string; age: string; when: string; place: string; summary?: string | null }) {
  const mark = useRef<HTMLSpanElement>(null);
  const [at, setAt] = useState<{ left?: number; right?: number; top: number } | null>(null);
  useEffect(() => {
    const row = mark.current?.parentElement;
    if (!row) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const enter = () => {
      timer = setTimeout(() => {
        const box = row.getBoundingClientRect();
        const top = Math.max(8, Math.min(box.top, window.innerHeight - 120));
        // Right to left the list is at the window's right edge, so the card opens to the left of the row.
        setAt(row.closest("[dir]")?.getAttribute("dir") === "rtl" ? { right: window.innerWidth - box.left + 8, top } : { left: box.right + 8, top });
      }, PREVIEW_DELAY);
    };
    const leave = () => { clearTimeout(timer); setAt(null); };
    // The keyboard gets the preview too: focus on the row's buttons shows it, leaving the row hides it.
    const focusIn = () => { clearTimeout(timer); enter(); };
    const focusOut = (event: FocusEvent) => { if (!row.contains(event.relatedTarget as Node | null)) leave(); };
    row.addEventListener("focusin", focusIn);
    row.addEventListener("focusout", focusOut);
    row.addEventListener("mouseenter", enter);
    for (const event of ["mouseleave", "mousedown", "contextmenu"]) row.addEventListener(event, leave);
    document.addEventListener("scroll", leave, true);
    return () => {
      clearTimeout(timer);
      row.removeEventListener("focusin", focusIn);
      row.removeEventListener("focusout", focusOut);
      row.removeEventListener("mouseenter", enter);
      for (const event of ["mouseleave", "mousedown", "contextmenu"]) row.removeEventListener(event, leave);
      document.removeEventListener("scroll", leave, true);
    };
  }, []);
  return (
    <span ref={mark} hidden>
      {at ? createPortal(
        <div className="row-preview" role="tooltip" dir={at.right === undefined ? undefined : "rtl"} style={at}>
          <div className="row-preview-title"><strong>{props.title}</strong><span title={props.when}>{props.age}</span></div>
          <div className="row-preview-place"><Icon name="folder" size={14} />{props.place}</div>
          {props.summary ? <p>{props.summary}</p> : null}
        </div>, document.body) : null}
    </span>
  );
}

/** One thing to try first, done once the window has seen it. */
export interface FirstStep { id: string; label: string; done: boolean; run: () => void }

/**
 * The card of a new installation above the sidebar's foot: what to try first, ticked off as it is done.
 * It folds to its title and progress, is dismissed from its menu, and says once that every step is done:
 * `onClose` keeps it away from then on. `settled` leaves that last word out, for a window with chats enough.
 */
export function FirstSteps(props: { steps: FirstStep[]; onClose: () => void; hidden?: boolean; collapsed?: boolean; onCollapse?: (collapsed: boolean) => void; settled?: boolean }) {
  const { text } = useDesktopText();
  const [menu, setMenu] = useState(false);
  const [finished, setFinished] = useState(false);
  const sawOpen = useRef(false);
  const ref = useDismiss(menu, () => setMenu(false));
  const done = props.steps.filter((step) => step.done).length;
  const all = done === props.steps.length;
  useEffect(() => {
    if (props.hidden) return;
    if (!all) { sawOpen.current = true; return; }
    if (sawOpen.current && !props.settled) setFinished(true);
    props.onClose();
  }, [all, props.hidden]);
  if (finished) {
    return (
      <section className="first-steps" aria-label={text("firstSteps")}>
        <header role="status"><Icon name="check" size={14} /><strong>{text("firstStepsComplete")}</strong><button className="icon" aria-label={text("closeFirstSteps")} title={text("close")} onClick={() => setFinished(false)}><Icon name="x" size={14} /></button></header>
      </section>
    );
  }
  if (props.hidden || all) return null;
  const collapse = (collapsed: boolean) => { setMenu(false); props.onCollapse?.(collapsed); };
  return (
    <section className={`first-steps${props.collapsed ? " collapsed" : ""}`} aria-label={text("firstSteps")}>
      <header>
        <strong>{text("firstSteps")}</strong><span className="first-steps-count">{text("stepsDone").replace("{done}", String(done)).replace("{total}", String(props.steps.length))}</span>
        {props.collapsed ? <button className="icon" aria-label={text("expandFirstSteps")} aria-expanded={false} title={text("expandFirstSteps")} onClick={() => collapse(false)}><Icon name="chevronRight" size={14} /></button> : null}
        <span className="menu-anchor" ref={ref}>
          <button className="icon" aria-label={text("firstStepsOptions")} title={text("firstStepsOptions")} aria-haspopup="menu" aria-expanded={menu} onClick={() => setMenu(!menu)}><Icon name="more" size={14} /></button>
          {menu ? (
            <span className="menu" role="menu" aria-label={text("firstStepsOptions")}>
              <button role="menuitem" onClick={() => collapse(!props.collapsed)}>{text(props.collapsed ? "expandFirstSteps" : "collapseFirstSteps")}</button>
              <button role="menuitem" onClick={() => { setMenu(false); props.onClose(); }}>{text("dismissFirstSteps")}</button>
            </span>
          ) : null}
        </span>
      </header>
      {props.collapsed ? null : <span className="meter" aria-hidden="true"><span style={{ width: `${(100 * done) / props.steps.length}%` }} /></span>}
      {props.collapsed ? null : props.steps.map((step) => (
        <button key={step.id} className={`first-step${step.done ? " done" : ""}`} disabled={step.done} onClick={step.run}><span className="first-step-mark" aria-hidden="true">{step.done ? <Icon name="check" size={12} /> : null}</span>{step.label}</button>
      ))}
    </section>
  );
}

/** A button with a tooltip that names the action and its key; `role="tooltip"` appears on hover and focus. */
export function TipButton(props: { label: string; keys: string; pressed?: boolean; icon: IconName; onClick: () => void; className?: string }) {
  return (
    <button className={`icon tip-button ${props.className ?? ""}`} aria-label={props.label} aria-pressed={props.pressed} onClick={props.onClick}>
      <Icon name={props.icon} size={16} />
      <span role="tooltip" className="tip">{props.label}{props.keys ? <kbd>{props.keys}</kbd> : null}</span>
    </button>
  );
}

/** The activity view in the sidebar (the bell): the attention list first, its options in a "…" menu. */
export function ActivitySidebar(props: {
  entries: AttentionEntry[];
  pinned: Thread[];
  scheduled: number;
  hidden: string[];
  label: (thread: Thread) => string;
  onToggleSection: (id: string) => void;
  onOpen: (threadId: string) => void;
  onOpenScheduled: () => void;
  onMarkAllRead: () => void;
  onArchiveRead: () => void;
}) {
  const [menu, setMenu] = useState(false);
  const ref = useDismiss(menu, () => setMenu(false));
  const shown = (id: string) => sectionShown(props.hidden, id);
  return (
    <div className="activity-side" role="region" aria-label="Activity">
      <h2 className="section-label activity-heading">
        <span>Needs you</span>
        <span className="menu-anchor" ref={ref}>
          <button className="icon" aria-label="More" aria-haspopup="menu" aria-expanded={menu} onClick={() => setMenu(!menu)}><Icon name="more" size={16} /></button>
          {menu ? (
            <span className="menu" role="menu" aria-label="Activity options">
              {ACTIVITY_SECTIONS.map((section) => (
                <button key={section.id} role="menuitemcheckbox" aria-checked={shown(section.id)} onClick={() => props.onToggleSection(section.id)}>
                  <span className="check">{shown(section.id) ? <Icon name="check" size={14} /> : null}</span>{section.label}
                </button>
              ))}
              <button role="menuitem" onClick={() => { setMenu(false); props.onMarkAllRead(); }}>Mark all as read</button>
              <button role="menuitem" onClick={() => { setMenu(false); props.onArchiveRead(); }}>Archive chats</button>
            </span>
          ) : null}
        </span>
      </h2>
      {shown("priority") ? (
        <div className="activity-list" role="list" aria-label="What needs you">
          {props.entries.length === 0 ? <p className="empty small" title="No chat is waiting, working or unread">Nothing needs attention</p> : null}
          {props.entries.map((entry) => (
            <button key={entry.thread.id} role="listitem" className="nav-row attention-row" title={entry.thread.cwd} onClick={() => props.onOpen(entry.thread.id)}>
              <span className="activity-summary">{props.label(entry.thread)}</span>
              {entry.states.map((state) => <span key={state} className={`attention-state ${state}`}>{STATE_LABELS[state]}</span>)}
            </button>
          ))}
        </div>
      ) : null}
      {shown("pinned") && props.pinned.length ? (
        <>
          <h2 className="section-label">Pinned</h2>
          <div className="activity-list" role="list" aria-label="Pinned chats">
            {props.pinned.map((thread) => (
              <button key={thread.id} role="listitem" className="nav-row" onClick={() => props.onOpen(thread.id)}><Icon name="pin" size={12} /><span className="activity-summary">{props.label(thread)}</span></button>
            ))}
          </div>
        </>
      ) : null}
      {shown("scheduled") && props.scheduled > 0 ? (
        <>
          <h2 className="section-label">Scheduled</h2>
          <button className="nav-row attention-row" onClick={props.onOpenScheduled}>
            <Icon name="clock" size={14} /><span className="activity-summary">{props.scheduled} finished task{props.scheduled === 1 ? "" : "s"} not seen</span>
          </button>
        </>
      ) : null}
    </div>
  );
}

/** Where focus goes on a key inside the open palette: Tab wraps at both ends, arrows walk the options; null leaves the key alone. */
export function paletteFocusTarget(count: number, active: number, key: string, shift: boolean): number | null {
  if (count < 1) return null;
  if (key === "Tab") {
    if (shift) return active <= 0 ? count - 1 : null;
    return active >= count - 1 ? 0 : null;
  }
  if (key === "ArrowDown") return Math.min(count - 1, active + 1);
  if (key === "ArrowUp") return Math.max(0, active - 1);
  return null;
}

export interface PaletteChat { id: string; title: string; key: string | null; summary?: string; /** The folder or project the chat is in. */ project?: string }

/** The centred search palette (R14): chats, Quick actions, Settings. `onQuery` hears what is typed; `found` are the chats it was said in. */
export function SearchPalette(props: { loading?: boolean; chats: PaletteChat[]; found: PaletteChat[]; onQuery: (query: string) => void; actions: { id: string; label: string; icon: IconName; key?: string; run: () => void }[]; onOpenChat: (id: string) => void; onSettings: () => void; onClose: () => void }) {
  const { text, shared } = useDesktopText();
  const settingsLabel = text("settings");
  const [query, setQuery] = useState("");
  const needle = query.trim().toLowerCase();
  const titled = props.chats.filter((chat) => !needle || `${chat.title}\n${chat.summary ?? ""}`.toLowerCase().includes(needle)).slice(0, 30);
  const chats = needle ? [...titled, ...props.found.filter((chat) => !titled.some((each) => each.id === chat.id))] : titled;
  const actions = props.actions.filter((action) => !needle || action.label.toLowerCase().includes(needle));
  const settings = !needle || settingsLabel.toLowerCase().includes(needle) || "settings".includes(needle);
  const first = () => {
    if (chats[0]) props.onOpenChat(chats[0].id);
    else if (actions[0]) actions[0].run();
    else if (settings) props.onSettings();
    else return;
    props.onClose();
  };
  return (
    <div className="dialog-backdrop palette-backdrop" onClick={props.onClose}>
      <section className="dialog palette" role="dialog" aria-modal="true" aria-label={shared("admin.audit.auditText.search")} onClick={(event) => event.stopPropagation()}
        onKeyDown={(event) => {
          const items = Array.from(event.currentTarget.querySelectorAll<HTMLElement>("input, button"));
          const target = paletteFocusTarget(items.length, items.indexOf(document.activeElement as HTMLElement), event.key, event.shiftKey);
          if (target === null) return;
          event.preventDefault();
          items[target]?.focus();
        }}>
        <label className="palette-field">
          <input type="search" role="searchbox" aria-label={text("searchChats")} placeholder={text("searchChats")} autoFocus value={query} onChange={(event) => { setQuery(event.target.value); props.onQuery(event.target.value); }}
            onKeyDown={(event) => { if (event.key === "Enter") first(); if (event.key === "Escape") props.onClose(); }} />
        </label>
        <div className="palette-list" role="listbox" aria-label={text("results")}>
          {chats.length ? <h3 className="palette-group">{text("chats")}</h3> : null}
          {chats.map((chat) => (
            <button key={chat.id} role="option" aria-selected="false" className="palette-option" onClick={() => { props.onClose(); props.onOpenChat(chat.id); }}>
              <span className="palette-title">{chat.title}{chat.summary ? <span className="palette-summary">{chat.summary}</span> : null}</span>{chat.project ? <span className="palette-project">{chat.project}</span> : null}{chat.key ? <kbd>{chat.key}</kbd> : null}
            </button>
          ))}
          {actions.length ? <h3 className="palette-group">{text("searchQuickActions")}</h3> : null}
          {actions.map((action) => (
            <button key={action.id} role="option" aria-selected="false" className="palette-option" onClick={() => { props.onClose(); action.run(); }}><Icon name={action.icon} size={14} /><span className="palette-title">{action.label}</span>{action.key ? <kbd>{action.key}</kbd> : null}</button>
          ))}
          {settings ? (
            <>
              <h3 className="palette-group">{settingsLabel}</h3>
              <button role="option" aria-selected="false" className="palette-option" onClick={() => { props.onClose(); props.onSettings(); }}><Icon name="settings" size={14} /><span className="palette-title">{settingsLabel}</span></button>
            </>
          ) : null}
          {props.loading ? <p className="empty small" role="status">{text("nodeLoading")}…</p> : null}
          {!props.loading && !chats.length && !actions.length && !settings ? <p className="empty small">{text("noMatches")}</p> : null}
        </div>
      </section>
    </div>
  );
}

/** The sidebar's foot (Q4, Q17): node status where Codex shows its usage line, the air-gapped mark beside it. */
export function SidebarFoot(props: { node: { text: string; tone: "ok" | "warn"; detail: string } | null; airgapped: { level: string; source: string } | null; advisor?: { state: string; text: string } | null; children?: ReactNode }) {
  const { text } = useDesktopText();
  if (!props.node && !props.airgapped && !props.advisor && !props.children) return null;
  return (
    <div className="sidebar-foot" role="contentinfo" aria-label={text("nodeStatus")}>
      {props.node ? <span className={`node-status ${props.node.tone}`} title={props.node.detail}><span className="status-dot-inline" aria-hidden="true" />{props.node.text}</span> : null}
      {props.airgapped ? <span className="airgap-mark" title={`${props.airgapped.source}`}><Icon name="shield" size={12} />{text("airGapped")}</span> : null}
      {props.advisor ? <span className={`advisor-line ${props.advisor.state}`} role="status">{text("advisor")}: {props.advisor.text}</span> : null}
      {props.children}
    </div>
  );
}
