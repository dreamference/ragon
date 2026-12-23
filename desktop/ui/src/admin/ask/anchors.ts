// The Ask Ragon box's anchors (spec §18.2): every page control the box may name carries a stable id.
// A page registers a control by spreading `askAnchor(page, id)` on it; `scripts/gen_admin_ask_reference.py`
// reads these calls (string literals only) into ragon-rs/web/admin-reference.json, and the reference test
// fails when a page control has no anchor or an anchor is missing from the reference.
import type { Area } from "../english";
import type { AskRow, AskRowKind } from "./port";
import { looksSecret } from "./session";

/** The DOM attributes of a registered control. */
export interface AskAnchor { "data-ask-id": string; "data-ask-page": Area; "data-ask-node"?: string }

/**
 * Registers one control of a page. `page` is the `areas` key the control lives on; `id` is the action id for an
 * action's button or form, `<action>.<field>` for one of its inputs, `fact.<page>.<name>` for a read-only status
 * card or notice and `<page>.<name>` for any other page control. `node` names the node of a per-node row.
 */
export const askAnchor = (page: Area, id: string, node?: string): AskAnchor =>
  node === undefined ? { "data-ask-id": id, "data-ask-page": page } : { "data-ask-id": id, "data-ask-page": page, "data-ask-node": node };

/**
 * Registers one row's control of a list (Purge on each removed account, Revoke on each key): the action's anchor
 * plus `data-ask-row`, the object the row stands for. A destination that names the row reaches that row's control;
 * one that does not reaches the list that holds the rows.
 */
export const askRow = (page: Area, id: string, row: string, node?: string): AskAnchor & { "data-ask-row": string } =>
  ({ ...askAnchor(page, id, node), "data-ask-row": row });

/** The kind of object each row control's `data-ask-row` names, by the control's id. A row control missing here
 * gives no selected row (fail closed); a test holds every `askRow` call of the pages to this list. */
export const rowKinds: Readonly<Record<string, AskRowKind>> = {
  "node.user.promote": "account", "node.user.demote": "account", "node.user.remove": "account",
  "node.user.invite-revoke": "invitation", "node.group.remove": "group",
  "node.sso.temp-password": "account", "node.sso.approve-link": "account", "node.sso.clear-deny": "account",
  "node.user.unlock": "account", "node.user.restore": "removedAccount", "node.user.purge": "removedAccount",
  "fleet.tag.remove": "tag", "node.user.stop": "userKey", "admin.key.revoke": "adminKey",
  "placement.set": "node", "node.drain": "node", "node.undrain": "node", "node.upgrade": "node", "fleet.cap.set": "node",
};

const rowValue = /^[^\u0000-\u001f\u007f]{1,256}$/;

/**
 * The selected row an element stands in: its nearest row control with a known kind on `page`, or none. Focus or a
 * press anywhere else on the page means no row is selected.
 */
export function selectedRow(element: Element, page: Area): AskRow | undefined {
  const control = element.closest("[data-ask-row]");
  if (!control || control.getAttribute("data-ask-page") !== page) return undefined;
  const id = control.getAttribute("data-ask-row") ?? "";
  const kind = Object.hasOwn(rowKinds, control.getAttribute("data-ask-id") ?? "") ? rowKinds[control.getAttribute("data-ask-id")!] : undefined;
  // A row id shaped like a credential never enters the box's context (a key's selector can look like one).
  if (!kind || !rowValue.test(id) || looksSecret(id)) return undefined;
  const node = control.getAttribute("data-ask-node");
  return node ? { kind, id, node } : { kind, id };
}

/** Where "take me there" goes: a node, a page and one registered control (none: the page itself), and for a
 * row's control the row's object. */
export interface AskDestination { node: string; page: Area; control?: string; row?: string }

/** How long the highlight stays on the reached control, in milliseconds. */
export const HIGHLIGHT_MS = 4000;

/** The class the shared style source gives the temporary highlight (HOOK adm-style-parity). */
export const HIGHLIGHT_CLASS = "ask-highlight";

const escape = (value: string): string => value.replace(/["\\]/g, "\\$&");

/** The selector of a destination's control: per-node rows match their node, page-wide controls match alone. */
export function anchorSelector({ page, control }: { page: Area; control: string }, node?: string): string {
  const base = `[data-ask-page="${escape(page)}"][data-ask-id="${escape(control)}"]`;
  return node === undefined ? base : `${base}[data-ask-node="${escape(node)}"]`;
}

/**
 * The one element a destination names in `root`, or null when it is absent, hidden or ambiguous: a per-node
 * element for the destination's node wins, else exactly one page-wide element; two matches fail closed.
 */
export function findAnchor(root: ParentNode, destination: AskDestination & { control: string }): HTMLElement | null {
  const named = { page: destination.page, control: destination.control };
  const perNode = Array.from(root.querySelectorAll<HTMLElement>(anchorSelector(named, destination.node)));
  let candidates = perNode.length ? perNode : Array.from(root.querySelectorAll<HTMLElement>(anchorSelector(named)))
    .filter(element => !element.hasAttribute("data-ask-node"));
  const rows = candidates.filter(element => element.hasAttribute("data-ask-row"));
  if (rows.length && rows.length === candidates.length) {
    if (destination.row !== undefined) {
      candidates = rows.filter(element => element.getAttribute("data-ask-row") === destination.row);
    } else {
      // No row named: the list that holds every row's control, when there is exactly one.
      const list = rows[0].closest<HTMLElement>("ul,ol,table");
      candidates = list && rows.every(element => list.contains(element)) ? [list] : [];
    }
  }
  if (candidates.length !== 1) return null;
  const [element] = candidates;
  return element.closest("[hidden],[aria-hidden='true'],[inert]") ? null : element;
}

/** Draws a control a page shows only on demand, asked with the control's id and the destination's row; true when
 * it changed the page to draw it (false while the page's data is still loading, or when it is drawn already). */
export type AskDrawer = (control: string, row?: string) => boolean;

const drawers = new Set<{ page: Area; prefix: string; draw: AskDrawer }>();

/**
 * Registers controls a page draws only on demand, by id prefix: the per-person limits live in a person's
 * details, which are on the page only while a person is open (spec §18.3 rows 22 and 23). "Take me there"
 * asks the page to draw such a control before it looks for it. Returns the unregistration.
 */
export function drawOnReach(page: Area, prefix: string, draw: AskDrawer): () => void {
  const entry = { page, prefix, draw };
  drawers.add(entry);
  return () => { drawers.delete(entry); };
}

/** Asks the page in view to draw a destination's control it shows only on demand; true when a page drew it. */
export function askToDraw(page: Area, control: string, row?: string): boolean {
  let drawn = false;
  for (const entry of drawers) {
    if (entry.page !== page || (control !== entry.prefix && !control.startsWith(`${entry.prefix}.`))) continue;
    if (entry.draw(control, row)) drawn = true;
  }
  return drawn;
}

/** What "take me there" needs from the shell: select the node and open the page, resolving once rendered. */
export interface AskNavigator {
  open(page: Area, node: string): Promise<void>;
  root(): ParentNode;
  announce(label: string): void;
}

/** The label a screen reader hears for the reached control: its own label, else its aria-label, else the id. */
export function anchorLabel(element: HTMLElement): string {
  const own = element.getAttribute("aria-label") ?? element.closest("label")?.textContent ?? element.textContent;
  return (own ?? "").trim() || element.getAttribute("data-ask-id") || "";
}

/**
 * "Take me there": select the node, open the page, scroll the control into view, focus it and highlight it for
 * a moment. It never submits anything. Returns false (and touches nothing) when the control is not there.
 */
export async function takeMeThere(navigator: AskNavigator, destination: AskDestination,
  later: (run: () => void, ms: number) => void = (run, ms) => { setTimeout(run, ms); }): Promise<boolean> {
  await navigator.open(destination.page, destination.node);
  if (destination.control === undefined) return true;
  const named = { ...destination, control: destination.control };
  // A control the page draws only on demand: ask for it, then let the page render it.
  if (!findAnchor(navigator.root(), named) && askToDraw(destination.page, destination.control, destination.row)) await navigator.open(destination.page, destination.node);
  const element = findAnchor(navigator.root(), named);
  if (!element) return false;
  for (let fold = element.closest("details"); fold; fold = fold.parentElement?.closest("details") ?? null) {
    (fold as HTMLDetailsElement).open = true;
  }
  const focusable = "input,select,textarea,button,a,[tabindex]";
  // The first control inside a section takes the focus, unless it is a destination of its own: focus there would
  // be read as the destination being that inner control, not the section the box named (r7 row 52).
  const inner = element.matches(focusable) ? null : element.querySelector<HTMLElement>(focusable);
  const target = element.matches(focusable) ? element : inner && inner.closest("[data-ask-id]") === element ? inner : element;
  element.scrollIntoView?.({ block: "center" });
  if (target === element && !element.matches(focusable)) element.setAttribute("tabindex", "-1");
  target.focus({ preventScroll: true });
  element.classList.add(HIGHLIGHT_CLASS);
  later(() => element.classList.remove(HIGHLIGHT_CLASS), HIGHLIGHT_MS);
  navigator.announce(anchorLabel(element));
  return true;
}
