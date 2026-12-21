// The Ask Ragon box (spec ADMIN_UI 18.1): a labelled button in the Admin header, a panel beside the
// page (a sheet on a phone), Alt+Shift+A to focus the question, focus back to the opener on dismiss.
// Model text is rendered as plain text only; links and buttons come from ids resolved on this page.
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode, type RefObject } from "react";
import type { AdminLocale } from "../../i18n";
import { Dialog } from "../ActionForm";
import { areas, en, type Area } from "../english";
import type { AdminTransport, NodeInfo, Session } from "../transport";
import { AskReview } from "./AskReview";
import { knownControl, ReferenceSearch } from "./ReferenceSearch";
import { ASK_ACTIONS_IN_APP, ASK_IN_APP } from "../askSwitch";
import { askToDraw, selectedRow } from "./anchors";
import type { AskPorts, AskReferenceEntry, AskReply, AskRow, AskTarget, ModelState } from "./port";
import { resolveProposal, resolveTarget, type ResolvedTarget } from "./resolve";
import { AskSession, byteLength, limits, type Notice, type Turn } from "./session";
import { askText, isolate, mark, shortcutKeys, type AskT } from "./text";
import "./ask.css";

export interface AskBoxOptions {
  /**
   * Ask's acting path is on (the node's `RAGON_ASK_ACTING`): only then is Ask labelled Preview (owner ruling 29,
   * 2026-12-21). Off, the 0.9.11 default, Ask is an advisor: it explains and links, and carries no Preview badge.
   */
  acting?: boolean;
  ports?: AskPorts;
  transport: AdminTransport;
  session: Session;
  area: Area;
  node: NodeInfo;
  phone: boolean;
  openArea(area: Area, nodeId: string): void;
  openJob(id: string): void;
  locale?: AdminLocale;
  /** The areas this administrator can open now; a destination elsewhere is unavailable. */
  visible?: readonly Area[];
}

// The node's Ask mode, from the shell (review ask-advisor-mode): review cards and the first-open notice follow
// it. Declared here as well as beside the Preview badge (owner ruling 29), so either change stands alone.
export interface AskBoxOptions {
  acting?: boolean;
}

export interface AskBox {
  open: boolean;
  /** The header button and the announcement region; null when no answering path is wired. */
  button: ReactNode;
  /** The panel (desktop) or sheet (phone); null while closed. */
  panel: ReactNode;
  /** Open the box, optionally with a field selected (field help: `<action>.<field>`). */
  show(field?: string): void;
}

const focusable = "input, select, textarea, button, a[href], [tabindex]";

const shown = (element: Element) => !element.closest("[hidden], [aria-hidden='true'], [inert]")
  && (typeof (element as HTMLElement).getClientRects !== "function" || (element as HTMLElement).getClientRects().length > 0);

/** Shown, or folded inside a closed <details> that is itself reachable: reveal() opens the fold. */
const present = (element: Element): boolean => {
  if (shown(element)) return true;
  if (element.closest("[hidden], [aria-hidden='true'], [inert]")) return false;
  const fold = element.parentElement?.closest("details:not([open])");
  return fold ? present(fold) : false;
};

/** At most one element: two candidates are ambiguous and fail closed. */
const single = <T,>(items: T[]): T | null => items.length === 1 ? items[0] : null;

/**
 * Find the control a destination names, failing closed. Its stable anchor first: a per-node row
 * (`data-ask-node`) for the destination's node wins, else exactly one page-wide anchor; anchors that exist
 * only for other nodes, hidden ones and duplicates give null. Then the trusted catalogue label, once.
 * Only a destination without a control lands on the page heading.
 */
export function locateControl(root: ParentNode, target: ResolvedTarget & { label?: string }): HTMLElement | null {
  if (!target.control) return root.querySelector<HTMLElement>("h1");
  const anchors = Array.from(root.querySelectorAll<HTMLElement>(`[data-ask-id="${cssEscape(target.control)}"]`)).filter(present);
  const perNode = anchors.filter(element => element.getAttribute("data-ask-node") === target.node.id);
  let candidates = perNode.length ? perNode : anchors.filter(element => !element.hasAttribute("data-ask-node"));
  // One control on every row of a list (Purge, Revoke): the destination names no row, so it is the list
  // that holds them all, when there is exactly one (as findAnchor of the page anchors).
  const rows = candidates.filter(element => element.hasAttribute("data-ask-row"));
  if (rows.length && rows.length === candidates.length) {
    const list = rows[0].closest<HTMLElement>("ul, ol, table");
    candidates = list && rows.every(element => list.contains(element)) ? [list] : [];
  }
  if (anchors.length) return single(candidates);
  if (!target.label) return null;
  const labelled = Array.from(root.querySelectorAll<HTMLLabelElement>("label")).filter(label => shown(label) && Array.from(label.childNodes)
    .filter(node => node.nodeType === 3).map(node => node.textContent ?? "").join("").trim() === target.label);
  const field = single(labelled);
  if (field) return field.control ?? field.querySelector<HTMLElement>("input, select, textarea") ?? field;
  if (labelled.length) return null;
  return single(Array.from(root.querySelectorAll<HTMLButtonElement>("button")).filter(button => shown(button) && button.textContent?.trim() === target.label));
}

function cssEscape(value: string): string {
  return typeof CSS !== "undefined" && CSS.escape ? CSS.escape(value) : value.replace(/["\\]/g, "\\$&");
}

/** Open every fold around the control, bring it into view, focus it and highlight it for a moment. */
export function reveal(element: HTMLElement): void {
  for (let fold = element.closest("details"); fold; fold = fold.parentElement?.closest("details") ?? null) fold.open = true;
  const control = element.matches(focusable) ? element : element.querySelector<HTMLElement>(focusable);
  const target = control ?? element;
  if (!control) target.tabIndex = -1;
  target.scrollIntoView?.({ block: "center" });
  target.focus({ preventScroll: true });
  // The attribute is styled in ask.css; the class is the shared Admin stylesheet's hook (adm-style-parity).
  element.setAttribute("data-ask-highlight", "");
  element.classList.add("ask-highlight");
  setTimeout(() => {
    element.removeAttribute("data-ask-highlight");
    element.classList.remove("ask-highlight");
  }, 4000);
}

/** A review card the box no longer holds: which change it was, never its inputs or its ticket. */
interface DroppedCard { action: string; node: string }
/** Per administrator, for this page load only: the card that ended with its session, until the box says so. */
const droppedCards = new Map<string, DroppedCard>();

/** Says that a dropped card's change was not applied and links to the page where the administrator makes it. */
function CardDropped({ card, transport, t, resolve, go }: {
  card: DroppedCard; transport: AdminTransport; t: AskT;
  resolve(target: AskTarget): (ResolvedTarget & { label?: string }) | null; go(target: ResolvedTarget & { label?: string }): void;
}) {
  // An account change named from a member lives on the primary, as resolveProposal has it.
  const [node, action] = [card.node, transport.primary].flatMap(id =>
    transport.catalogue(id).filter(item => item.id === card.action).map(item => [id, item] as const))[0] ?? [];
  const page = action && (resolve({ area: action.area, node, control: action.id }) ?? resolve({ area: action.area, node }));
  return <>
    <p className="ask-note" data-testid="ask-review-dropped">{t("admin.ask.cardDropped")}</p>
    {page && <button type="button" className="ask-link" data-testid="ask-dropped-page" data-area={page.area}
      data-control={page.control} onClick={() => go(page)}>{linkLabel(t, page.place)}</button>}
  </>;
}

export function useAskBox(options: AskBoxOptions): AskBox {
  const { transport, area, node, phone } = options;
  const ports = ASK_IN_APP ? options.ports : undefined;
  // Ask's mode on the node: the shell passes it as `acting`; without it, the transport's last reading. Only an
  // acting node shows review cards: when the node says advisor (at connect, or read again before a card sends),
  // every card the box still holds is dropped, and a dropped card sends nothing.
  const nodeMode = useSyncExternalStore(
    useCallback((listener: () => void) => transport.watchAskMode?.(listener) ?? (() => {}), [transport]),
    () => transport.askMode?.() ?? "advisor",
    () => transport.askMode?.() ?? "advisor",
  );
  const acting = ASK_ACTIONS_IN_APP && (options.acting ?? nodeMode === "acting");
  const store = useMemo(() => ports ? new AskSession(ports.answer) : null, [ports]);
  const [droppedCard, setDroppedCard] = useState<DroppedCard>();
  const previewKey = `ragon.admin.ask.previewSeen.${JSON.stringify([options.session.accounts, options.session.user])}`;
  // A session that ends (a lock, a new connection, leaving Admin) takes its card with it: the next time this
  // administrator opens the box, it says once that the change was not applied, and where to make it.
  useEffect(() => () => {
    const waiting = store?.waitingCard();
    if (waiting) droppedCards.set(previewKey, { action: waiting.action, node: waiting.node });
    store?.dispose();
  }, [store, ports, previewKey]);
  // A dropped card is also over in the session: its turn is discarded (now, and for any proposal that still
  // arrives while the node is an advisor), so the next question carries no pending review.
  useEffect(() => {
    if (acting || !store) return;
    store.discardOpen();
    return store.subscribe(() => store.discardOpen());
  }, [acting, store]);
  const text = useMemo(() => askText(options.locale), [options.locale]);
  const [open, setOpen] = useState(false);
  const [previewNoticeFor, setPreviewNoticeFor] = useState<string>();
  const previewSeen = useRef(new Set<string>());
  const [field, setField] = useState<string>();
  const [focusTick, setFocusTick] = useState(0);
  const [model, setModel] = useState<ModelState>("ready");
  const [announce, setAnnounce] = useState("");
  const [destination, setDestination] = useState<{ target: ResolvedTarget & { label?: string }; seq: number }>();
  const opener = useRef<HTMLButtonElement>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  const returnTo = useRef<HTMLElement | null>(null);
  const keepFocus = useRef(false);
  const wasOpen = useRef(false);
  // The selected row (spec rows that say "this group", "this account"): the row control the administrator last
  // focused or pressed on this page. Any other page control clears it, and so does another page or node; the box,
  // its opener and dialogs are not the page, so focus there keeps it.
  const [row, setRow] = useState<AskRow>();
  const page = useRef(area);
  page.current = area;
  useEffect(() => { setRow(undefined); }, [area, node.id]);
  useEffect(() => {
    if (!store) return;
    const note = (event: Event) => {
      const target = event.target;
      if (!(target instanceof Element) || target === document.body || target === document.documentElement) return;
      if (target.closest("[data-ask-root], dialog, [role='dialog'], [role='alertdialog']") || opener.current?.contains(target)) return;
      setRow(selectedRow(target, page.current));
    };
    document.addEventListener("focusin", note, true);
    document.addEventListener("pointerdown", note, true);
    return () => {
      document.removeEventListener("focusin", note, true);
      document.removeEventListener("pointerdown", note, true);
    };
  }, [store]);

  const show = useCallback((selected?: string) => {
    if (!store) return;
    const active = document.activeElement;
    if (!wasOpen.current) {
      returnTo.current = active instanceof HTMLElement && !active.closest("[data-ask-root]") && active !== document.body ? active : null;
      if (!previewSeen.current.has(previewKey)) {
        let first = true;
        previewSeen.current.add(previewKey);
        try {
          first = localStorage.getItem(previewKey) !== "yes";
          if (first) localStorage.setItem(previewKey, "yes");
        } catch {
          // With storage blocked, remember the flag while this Admin shell is mounted.
        }
        setPreviewNoticeFor(first ? previewKey : undefined);
      }
    }
    if (selected !== undefined) setField(selected);
    setOpen(true);
    setFocusTick(tick => tick + 1);
  }, [store, previewKey]);

  const close = useCallback(() => setOpen(false), []);

  // Told once: when the box opens, or at once in a box that was open when its session ended.
  useEffect(() => {
    const dropped = open && store ? droppedCards.get(previewKey) : undefined;
    if (!dropped) return;
    droppedCards.delete(previewKey);
    setDroppedCard(dropped);
  }, [open, store, previewKey]);

  // After the frame: the phone sheet's showModal() moves focus to its first button, so focus the input after it.
  useEffect(() => {
    if (!focusTick) return;
    input.current?.focus();
    const frame = requestAnimationFrame(() => input.current?.focus());
    return () => cancelAnimationFrame(frame);
  }, [focusTick]);

  // Focus goes back to what opened the box; if that is gone (the page changed), to the header button.
  useEffect(() => {
    if (wasOpen.current && !open && !keepFocus.current) {
      const back = returnTo.current?.isConnected ? returnTo.current : opener.current;
      back?.focus();
    }
    keepFocus.current = false;
    wasOpen.current = open;
    if (!open) {
      setPreviewNoticeFor(undefined);
      setDroppedCard(undefined);
    }
  }, [open]);

  useEffect(() => {
    if (!store) return;
    const onKey = (event: KeyboardEvent) => {
      if (!(event.altKey && event.shiftKey && !event.ctrlKey && !event.metaKey && event.code === "KeyA")) return;
      // A page dialog (a confirmation) keeps the keyboard; the box waits until it is closed.
      const modal = document.querySelector("dialog[open]");
      if (modal && !modal.querySelector("[data-ask-root]")) return;
      event.preventDefault();
      show();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [store, show]);

  // A change of page or node invalidates every proposal made for another page or node.
  useEffect(() => { store?.invalidate(area, node.id); }, [store, area, node.id]);

  // The model's state is read asynchronously; Admin never waits for it.
  useEffect(() => {
    if (!open || !ports?.answer.status) return;
    let live = true;
    ports.answer.status().then(state => { if (live) setModel(state); }, () => { if (live) setModel("down"); });
    return () => { live = false; };
  }, [open, ports]);

  // The installed reference, read once per box session for local search and trusted destinations.
  const [entries, setEntries] = useState<AskReferenceEntry[]>();
  useEffect(() => { setEntries(undefined); }, [ports]);
  // A reference that could not be read is read again the next time the box opens.
  useEffect(() => { if (!open) setEntries(found => found?.length ? found : undefined); }, [open]);
  useEffect(() => {
    if (!open || entries || !ports?.answer.reference) return;
    let live = true;
    ports.answer.reference().then(found => { if (live) setEntries(found); }, () => { if (live) setEntries([]); });
    return () => { live = false; };
  }, [open, ports, entries]);

  const go = useCallback((target: ResolvedTarget & { label?: string }) => {
    options.openArea(target.area, target.node.id);
    if (phone) {
      keepFocus.current = true;
      setOpen(false);
    }
    setDestination({ target, seq: Date.now() });
  }, [options, phone]);

  useEffect(() => {
    if (!destination) return;
    const { target } = destination;
    const main = document.querySelector(".admin-shell main");
    if (!main) return;
    let settled = false;
    let drawn = false;
    const attempt = () => {
      const element = locateControl(main, target);
      // A control the page draws only on demand (a person's limits): ask on every change until the page,
      // mounted and loaded, has drawn it once.
      if (!element && !drawn && target.control) drawn = askToDraw(target.area, target.control);
      if (!element || settled) return;
      settled = true;
      observer.disconnect();
      reveal(element);
      setAnnounce(text.t("admin.ask.opened", { place: target.place }));
    };
    const observer = new MutationObserver(attempt);
    observer.observe(main, { childList: true, subtree: true });
    attempt();
    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      observer.disconnect();
      setAnnounce(text.t("admin.ask.missing", { place: target.place, node: target.node.name }));
    }, 3000);
    return () => { observer.disconnect(); clearTimeout(timer); };
  }, [destination, text]);

  if (!store) return { open: false, button: null, panel: null, show };

  const keys = shortcutKeys();
  const title = text.t("admin.ask.title");
  const previewLabel = text.t("admin.ask.preview");
  const preview = options.acting === true;
  const titleBadge = preview ? <span id="ask-title-preview" className="ask-preview-tag">{previewLabel}</span> : null;
  const button = <>
    <button ref={opener} type="button" className="ask-open" data-testid="ask-open" aria-expanded={open}
      aria-haspopup={phone ? "dialog" : undefined} aria-keyshortcuts="Alt+Shift+A"
      aria-label={title} aria-describedby={preview ? "ask-open-preview" : undefined}
      title={text.t("admin.ask.shortcut", { keys })} onClick={() => open ? close() : show()}>
      {title}{preview && <> <span id="ask-open-preview" className="ask-preview-tag">{previewLabel}</span></>}</button>
    <p role="status" className="ask-sr" data-testid="ask-announce">{announce}</p>
  </>;
  if (!open) return { open, button, panel: null, show };

  const body = <AskPanelBody {...{ store, text, phone, area, node, model, field, row, close, go, input, transport, entries }} visible={options.visible}
    titleBadge={titleBadge} previewNotice={previewNoticeFor === previewKey} acting={acting} droppedCard={droppedCard}
    session={options.session} actions={acting ? ports?.actions : undefined} openJob={options.openJob}
    openArea={(next, id) => options.openArea(next as Area, id)} />;
  const panel = phone
    ? <Dialog title={title} titleSuffix={titleBadge} describedBy={preview ? "ask-title-preview" : undefined} close={close}>{body}</Dialog>
    : <aside className="ask-panel" aria-labelledby="ask-title" aria-describedby={preview ? "ask-title-preview" : undefined} onKeyDown={event => {
        if (event.key === "Escape" && !(event.target as HTMLElement).closest("dialog")) {
          event.preventDefault();
          close();
        }
      }}>{body}</aside>;
  return { open, button, panel, show };
}

function noticeText(t: AskT, notice: Notice): string {
  switch (notice.kind) {
    case "tooLong": return t("admin.ask.tooLong", { limit: notice.limit });
    case "secret": return t("admin.ask.secret");
    case "oneAtATime": return t("admin.ask.oneAtATime");
    case "throttled": return t("admin.ask.throttled", { seconds: notice.seconds });
    case "trimmed": return t("admin.ask.trimmed");
  }
}

function AskPanelBody({ store, text, phone, area, node, model, field, row, close, go, input, transport, session, actions, openJob, openArea, visible, entries, titleBadge, previewNotice, acting, droppedCard }: {
  droppedCard?: DroppedCard; titleBadge: ReactNode; previewNotice: boolean; acting: boolean;
  visible?: readonly Area[]; entries?: readonly AskReferenceEntry[]; store: AskSession; text: ReturnType<typeof askText>; phone: boolean; area: Area; node: NodeInfo; model: ModelState;
  field?: string; row?: AskRow; close(): void; go(target: ResolvedTarget & { label?: string }): void;
  input: RefObject<HTMLTextAreaElement | null>; transport: AdminTransport; session: Session;
  actions: AskPorts["actions"]; openJob(id: string): void; openArea(area: string, node: string): void;
}) {
  const { t } = text;
  const snap = useSyncExternalStore(store.subscribe, store.snapshot, store.snapshot);
  const [draft, setDraft] = useState("");
  const used = byteLength(draft);
  const over = used > limits.questionBytes;
  const modelState = model;
  // A selected field is a control id; it is shown by its catalogue label and sent only when it resolves.
  const fieldPlace = field ? resolveTarget(transport, { area, control: field }, node) : null;
  const fieldLabel = fieldPlace?.control && fieldPlace.place.includes(" → ") ? fieldPlace.place.split(" → ").slice(1).join(" → ") : undefined;
  const selected = fieldLabel ? fieldPlace!.control : undefined;

  function send(words: string) {
    const outcome = store.send(words, { area, node: node.id, nodeName: node.name, field: selected, ...(row && { row }), locale: text.locale });
    // A sent question leaves the box; a draft that looked like a secret is cleared without echo.
    if (outcome === "sent" || outcome === "secret") setDraft("");
    input.current?.focus();
  }

  const resolve = (target: AskTarget) => {
    const resolved = resolveTarget(transport, target, node, knownControl(entries));
    if (!resolved || (visible && !visible.includes(resolved.area))) return null;
    const label = resolved.place.includes(" → ") ? resolved.place.split(" → ").slice(1).join(" → ") : undefined;
    return { ...resolved, label };
  };
  // Busy, down, failed, refused or unavailable: offer the local reference and the usual pages in place.
  const last = snap.turns.at(-1)?.reply as AskReply | { kind: "failed" } | undefined;
  const needsReference = modelState !== "ready" || last?.kind === "busy" || last?.kind === "down" || last?.kind === "failed"
    || last?.kind === "refusal" || (last?.kind === "answer" && last.target !== undefined && !resolve(last.target));

  return <div className="ask-body" data-ask-root data-testid="ask-panel" {...text.attributes}>
    {phone
      ? <button type="button" className="ask-back" data-testid="ask-close" onClick={close}>{t("admin.ask.back")}</button>
      : <header className="ask-head">
          <h2><span id="ask-title">{t("admin.ask.title")}</span> {titleBadge}</h2>
          <button type="button" className="ask-close" data-testid="ask-close" aria-label={t("admin.ask.close")}
            title={t("admin.ask.close")} onClick={close}>×</button>
        </header>}
    {previewNotice && <p className="ask-state ask-preview-notice">{t(acting ? "admin.ask.actingNotice" : "admin.ask.previewNotice")} {t("admin.ask.testedEnglish")}</p>}
    {droppedCard && <div role="status"><CardDropped card={droppedCard} {...{ transport, t, resolve, go }} /></div>}
    <p className="ask-context">{isolate(t("admin.ask.context", { area: areas[area], node: mark }), node.name)}</p>
    {fieldLabel && <p className="ask-context">{isolate(t("admin.ask.field", { field: mark }), fieldLabel)}</p>}
    {modelState !== "ready" && <p role="status" className="ask-state" data-testid={modelState === "busy" ? "ask-busy" : "ask-down"}>
      {t(modelState === "busy" ? "admin.ask.busy" : "admin.ask.down")}</p>}
    <ol className="ask-log" role="log" aria-live="polite" aria-label={t("admin.ask.log")}>
      {snap.turns.length === 0 && <li className="ask-intro"><p>{t("admin.ask.intro")}</p><p>{t("admin.ask.sessionOnly")}</p></li>}
      {snap.turns.map(turn => <li key={turn.id} className="ask-turn" data-testid="ask-turn" data-turn={turn.id}>
        <p className="ask-q"><span className="ask-who">{t("admin.ask.you")}</span> <span dir="auto">{turn.words}</span></p>
        {turn.reply && <div className="ask-a" data-testid="ask-reply"
          data-kind={replyCase(turn, resolve, transport)} data-reply={turn.reply.kind}
          {...turn.reply.kind === "proposal" && { "data-review": turn.id, "data-review-state": turn.proposal ?? "discarded" }}>
          <span className="ask-who">{t("admin.ask.answer")}</span>
          <Reply {...{ turn, t, resolve, go, send, transport, session, actions, openJob, openArea, store, node, acting }} />
        </div>}
      </li>)}
    </ol>
    {needsReference && <ReferenceSearch {...{ entries, t, resolve, go }} />}
    {snap.pending && <p role="status" className="ask-pending" data-testid="ask-pending">{t("admin.ask.thinking")}</p>}
    {snap.notice && <p role={snap.notice.kind === "secret" ? "alert" : "status"} className="ask-notice" data-testid="ask-limit"
      data-notice={snap.notice.kind}>{noticeText(t, snap.notice)}</p>}
    <form className="ask-form" onSubmit={event => { event.preventDefault(); if (!over) send(draft); }}>
      <label htmlFor="ask-input">{t("admin.ask.input")}</label>
      <textarea id="ask-input" ref={input} data-testid="ask-input" data-empty={draft === "" ? "yes" : "no"} rows={3} dir="auto" value={draft}
        aria-describedby="ask-bytes" aria-invalid={over || undefined} autoComplete="off" spellCheck
        onChange={event => { setDraft(event.target.value); store.dismissNotice(); }}
        onKeyDown={event => {
          if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
            event.preventDefault();
            if (!over && !snap.pending) send(draft);
          }
        }} />
      <div className="ask-form-row">
        <span id="ask-bytes" className="ask-bytes" data-over={over || undefined}>
          {t("admin.ask.bytes", { used, limit: limits.questionBytes })}</span>
        <button className="primary" data-testid="ask-send" disabled={!draft.trim() || over || snap.pending}>{t("admin.ask.send")}</button>
      </div>
    </form>
  </div>;
}

/**
 * The label of an answer's one page link, in the box's language: the page and control it opens, isolated as its own
 * run (<bdi>) so an English page name keeps its order inside a right-to-left sentence.
 */
export function linkLabel(t: AskT, place: string): ReactNode {
  return isolate(t("admin.ask.goTo", { place: mark }), place);
}

/**
 * The reply's outcome in the conformance vocabulary (rel11-ask-conf): answer (with or without its one page link), propose, clarify,
 * refuse, unavailable (a place or action that does not resolve), busy, down (the model) or dismiss (a proposal a newer proposal superseded or the administrator dropped). `data-reply` keeps the raw kind.
 */
export function replyCase(turn: Turn, resolve: (target: AskTarget) => unknown, transport: AdminTransport): string {
  const reply = turn.reply as AskReply | { kind: "failed" } | undefined;
  switch (reply?.kind) {
    // No navigate kind (owner ruling 2026-12-19): a link is part of an answer; one that does not resolve here is unavailable.
    case "answer": return reply.target && !resolve(reply.target) ? "unavailable" : "answer";
    case "proposal": {
      if (turn.proposal === "discarded") return "dismiss";
      // A name or value the node's lists do not hold (a group that is not there) is a question back, not a place that is unavailable.
      const resolved = resolveProposal(transport, reply.proposal);
      return resolved.ok ? "propose" : resolved.reason === "inputs" ? "clarify" : "unavailable";
    }
    case "question": return "clarify";
    case "busy": case "throttled": return "busy";
    case "down": return "down";
    default: return "refuse";
  }
}

function Reply({ turn, t, resolve, go, send, transport, session, actions, openJob, openArea, store, node, acting }: {
  turn: Turn; t: AskT; resolve(target: AskTarget): (ResolvedTarget & { label?: string }) | null;
  go(target: ResolvedTarget & { label?: string }): void; send(words: string): void; transport: AdminTransport;
  session: Session; actions: AskPorts["actions"]; openJob(id: string): void; openArea(area: string, node: string): void;
  store: AskSession; node: NodeInfo; acting: boolean;
}) {
  const reply = turn.reply as AskReply | { kind: "failed" };
  const said = "text" in reply && reply.text ? <p className="ask-text" dir="auto">{reply.text}</p> : null;
  const notes = <>
    {turn.withheld && <p className="ask-note">{t("admin.ask.withheld")}</p>}
    {turn.cut && <p className="ask-note">{t("admin.ask.cut", { limit: limits.answerBytes })}</p>}
  </>;
  const place = (target: AskTarget, testId: string, label: (place: string) => ReactNode) => {
    const resolved = resolve(target);
    if (!resolved) {
      return <p className="ask-note" data-testid="ask-unavailable">
        {t("admin.ask.missing", { place: areas[target.area as Area] ?? en.admin, node: node.name })}</p>;
    }
    return <button type="button" className="ask-link" data-testid={testId} data-area={resolved.area}
      data-control={resolved.control} onClick={() => go(resolved)}>{label(resolved.place)}</button>;
  };
  const when = (iso?: string) => {
    if (!iso) return undefined;
    const date = new Date(iso);
    return Number.isNaN(date.getTime()) ? undefined
      : new Intl.DateTimeFormat(document.documentElement.lang || undefined, { dateStyle: "short", timeStyle: "short" }).format(date);
  };
  const evidenceList = (evidence?: AskTarget[]) => evidence?.length ? <ul className="ask-evidence">{evidence.map((target, index) => <li key={index}>
    {place(target, "ask-evidence", where => {
      const time = when(target.observedAt);
      return time ? t("admin.ask.evidence", { place: where, time }) : t("admin.ask.evidenceUndated", { place: where });
    })}</li>)}</ul> : null;
  switch (reply.kind) {
    case "answer":
      return <>{said}{notes}{evidenceList(reply.evidence)}
        {reply.target && place(reply.target, "ask-destination", where => linkLabel(t, where))}</>;
    case "refusal":
      return <>{said}{notes}{reply.target ? place(reply.target, "ask-destination", where => linkLabel(t, where))
        : null}</>;
    case "question": {
      const choices = (reply.nodes ?? []).map(id => transport.nodes.find(item => item.id === id)).filter(item => item !== undefined);
      return <>{said ?? <p>{t("admin.ask.chooseNode")}</p>}{notes}
        {choices.length > 0 && <div className="ask-choices" role="group" aria-label={t("admin.ask.chooseNode")}>
          {choices.map(choice => <button type="button" key={choice.id} onClick={() => send(choice.name)}><bdi>{choice.name}</bdi></button>)}
        </div>}{evidenceList(reply.evidence)}</>;
    }
    case "proposal":
      // A card kept from an acting node is dropped once the node is an advisor: never rendered, so it sends nothing.
      if (!acting) return <>{said}{notes}<CardDropped card={reply.proposal} {...{ transport, t, resolve, go }} /></>;
      return <>{said}{notes}
        <AskReview proposal={reply.proposal} state={turn.proposal ?? "discarded"} outcome={turn.outcome} words={turn.words}
          {...{ transport, session, actions, t, openJob, openArea }}
          onSubmitting={now => store.setSubmitting(turn.id, now)}
          onState={(next, outcome) => store.setProposal(turn.id, next, outcome)} /></>;
    case "busy":
      return <p data-testid="ask-busy">{t("admin.ask.busy")}</p>;
    case "down":
      return <p data-testid="ask-down">{t("admin.ask.down")}</p>;
    case "throttled":
      return <p data-testid="ask-limit">{t("admin.ask.throttled", { seconds: Math.max(1, Math.ceil(reply.retryAfterMs / 1000)) })}</p>;
    case "tooLong":
      return <p data-testid="ask-limit">{t("admin.ask.tooLong", { limit: reply.limit })}</p>;
    case "failed":
      return <p>{t("admin.ask.failed")}</p>;
  }
}
