// The first-run setup wizard's steps and progress (owner answer 33, spec RQ-33.1, row A59): first
// admin account, host safety checks, model download, primary or secondary, optional remote access,
// optional phone bridge, final check. Every step is skippable and doable later from its area. Each
// step runs only actions the node's catalogue offers, through the transport; a step whose actions
// the node does not offer says so and points at its area.
import type { Area } from "../../english";
import type { Action, AdminTransport, Session } from "../../transport";

export type StepId = "account" | "host" | "model" | "role" | "remote" | "bridge" | "check";
export interface StepDef { id: StepId; area: Area; actions: readonly string[]; optional?: true }

export const FIRST_RUN_STEPS: readonly StepDef[] = [
  { id: "account", area: "accounts", actions: ["second-step.enrol", "second-step.confirm"] },
  { id: "host", area: "host", actions: ["host.check", "host.setup"] },
  { id: "model", area: "models", actions: ["model.download"] },
  { id: "role", area: "nodes", actions: [] },
  { id: "remote", area: "remote", actions: ["remote.setup"], optional: true },
  { id: "bridge", area: "messengers", actions: ["signal.setup", "chat.telegram.setup"], optional: true },
  { id: "check", area: "dashboard", actions: ["status", "host.check"] },
];

export type StepMark = "done" | "skipped";
export interface FirstRunState { step: number; marks: Partial<Record<StepId, StepMark>>; finished: boolean }
export interface Store { getItem(key: string): string | null; setItem(key: string, value: string): void }

export const freshState = (): FirstRunState => ({ step: 0, marks: {}, finished: false });
/** One record per primary, so a profile that manages two fleets keeps two. */
export const storageKey = (primary: string) => `ragon.admin.firstRun.${primary}`;

/** The browser's storage, or none (a test, a locked-down profile): without it the wizard never opens by itself. */
export function browserStore(): Store | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

const stepIds = new Set<string>(FIRST_RUN_STEPS.map(step => step.id));

/** The saved progress, or null when the wizard never ran for this primary; a malformed record counts as never run. */
export function loadState(store: Store | null, primary: string): FirstRunState | null {
  let raw: string | null = null;
  try {
    raw = store?.getItem(storageKey(primary)) ?? null;
  } catch {
    return null;
  }
  if (!raw) return null;
  try {
    const value: unknown = JSON.parse(raw);
    if (!value || typeof value !== "object") return null;
    const { step, marks, finished } = value as Record<string, unknown>;
    if (!Number.isInteger(step) || (step as number) < 0 || (step as number) >= FIRST_RUN_STEPS.length) return null;
    if (typeof finished !== "boolean" || !marks || typeof marks !== "object") return null;
    const clean: FirstRunState["marks"] = {};
    for (const [id, mark] of Object.entries(marks as Record<string, unknown>)) {
      if (stepIds.has(id) && (mark === "done" || mark === "skipped")) clean[id as StepId] = mark;
    }
    return { step: step as number, marks: clean, finished };
  } catch {
    return null;
  }
}

export function saveState(store: Store | null, primary: string, state: FirstRunState): void {
  try {
    store?.setItem(storageKey(primary), JSON.stringify(state));
  } catch {
    // A full or refused storage only loses the resume point.
  }
}

/**
 * Offered on the Dashboard of a primary whose setup was never finished or skipped; never in the
 * sample preview or without storage. The offer never replaces a page by itself.
 */
export function shouldOffer(store: Store | null, primary: string, preview: boolean): boolean {
  if (preview || !store) return false;
  return !(loadState(store, primary)?.finished ?? false);
}

/** The wizard shows in the area it was opened from; choosing another area in the menu closes it (progress stays). */
/**
 * The wizard shows only in the area it was opened from and only while the primary is the selected
 * node: its actions run on the primary, and the job drawer and the node picker follow the selection.
 */
export const wizardShown = (openedAt: string | null, area: string, selected: string, primary: string): boolean =>
  openedAt !== null && openedAt === area && selected === primary;

/** Marks the current step and moves to the next; the last step stays where it is. */
export function advance(state: FirstRunState, mark: StepMark): FirstRunState {
  const id = FIRST_RUN_STEPS[state.step].id;
  return { ...state, marks: { ...state.marks, [id]: mark }, step: Math.min(state.step + 1, FIRST_RUN_STEPS.length - 1) };
}

export const goBack = (state: FirstRunState): FirstRunState => ({ ...state, step: Math.max(state.step - 1, 0) });

/** Finish on the last step: the final check counts as done. */
export const finish = (state: FirstRunState): FirstRunState =>
  ({ ...state, marks: { ...state.marks, check: "done" }, finished: true });

/** "Skip setup": closes the wizard and keeps what was done; it does not open by itself again. */
export const dismiss = (state: FirstRunState): FirstRunState => ({ ...state, finished: true });

/** Reopened from Settings: starts at the first step not done. */
export function reopen(state: FirstRunState | null): FirstRunState {
  const base = state ?? freshState();
  const first = FIRST_RUN_STEPS.findIndex(step => base.marks[step.id] !== "done");
  return { ...base, finished: false, step: first < 0 ? 0 : first };
}

/** The steps not done yet, each with the area it can be done in later. */
export const leftForLater = (state: FirstRunState): StepDef[] =>
  FIRST_RUN_STEPS.filter(step => step.id !== "check" && state.marks[step.id] !== "done");

/** The step's actions this node offers, in the step's order; `missing` when it offers none of them. */
export function stepActions(transport: AdminTransport, node: string, step: StepDef): { actions: Action[]; missing: boolean } {
  const offered = transport.catalogue(node);
  const actions = step.actions
    .map(id => offered.find(action => action.id === id))
    .filter((action): action is Action => action !== undefined);
  return { actions, missing: step.actions.length > 0 && actions.length === 0 };
}

/**
 * How "Continue" marks a step: a step this node does not offer, or a first account that is not
 * there yet, is left for later ("skipped") so the final check lists it; anything else is done
 * (an existing account is done even where the second-step actions are not offered).
 */
export function continueMark(transport: AdminTransport, node: string, step: StepDef, session: Session): StepMark {
  // The account step is about the account; its second-step forms are extra.
  if (step.id === "account") return accountStep(session).kind === "exists" ? "done" : "skipped";
  return stepActions(transport, node, step).missing ? "skipped" : "done";
}

/**
 * The account step (AUTH §8.6, spec T15): the first account is made only at the node. With accounts
 * on, an admin who reached Admin is that account (or a later admin); with accounts off, someone at
 * the node is told the command, and anyone else (the local network, the overlay) is refused.
 */
export type AccountVerdict = { kind: "exists"; user: string } | { kind: "atNode" } | { kind: "refused" };
export function accountStep(session: Session): AccountVerdict {
  if (session.accounts) {
    return session.signedIn && session.user ? { kind: "exists", user: session.user } : { kind: "refused" };
  }
  return session.local ? { kind: "atNode" } : { kind: "refused" };
}
