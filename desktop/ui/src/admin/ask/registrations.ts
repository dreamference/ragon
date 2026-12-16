// The page side of the Ask Ragon reference (spec §18.2): every control the Admin pages register, read from the
// pages themselves. Two sources, nothing typed by hand:
//  - the actions the shell presents (production.ts `presentedActions`): the action's own button and one control
//    per input (`<action>.<field>`), on the action's area; ActionForm and the Developer page anchor these;
//  - every `askAnchor("<page>", "<id>"...)` call with literal arguments in the Admin sources.
// registrations.test.ts writes the result to pages.generated.json, which scripts/gen_admin_ask_reference.py joins
// with the CLI parser and policy.json into ragon-rs/web/admin-reference.json.
import policyFile from "../../../../../ragon-rs/web/policy.json";
import { areas, type Area } from "../english";
import type { Action } from "../transport";

export type ControlKind = "action" | "field" | "fact" | "control";

export interface Registration {
  page: Area;
  id: string;
  kind: ControlKind;
  /** The catalogue action an action or field control drives. */
  action?: string;
  field?: string;
  /** One element per node row (`data-ask-node`), not one per page. */
  perNode: boolean;
}

interface CatalogueEntry { inputs: Record<string, unknown> }
const catalogue = (policyFile as unknown as { adminActions: { actions: Record<string, CatalogueEntry> } }).adminActions.actions;

/** What an id names: an action, an action's input, a read-only fact, or another page control. */
export function classify(id: string): Pick<Registration, "kind" | "action" | "field"> {
  if (Object.hasOwn(catalogue, id)) return { kind: "action", action: id };
  const cut = id.lastIndexOf(".");
  if (cut > 0) {
    const action = id.slice(0, cut);
    const field = id.slice(cut + 1);
    if (Object.hasOwn(catalogue, action) && Object.hasOwn(catalogue[action].inputs, field)) return { kind: "field", action, field };
  }
  if (id.startsWith("fact.")) return { kind: "fact" };
  return { kind: "control" };
}

const CALL = /askAnchor\(\s*"([a-zA-Z]+)",\s*"([^"`$]+)"\s*(,)?/g;

/** The literal `askAnchor` calls of one source file. */
export function literalAnchors(source: string): Registration[] {
  return Array.from(source.matchAll(CALL), ([, page, id, comma]) => {
    if (!Object.hasOwn(areas, page)) throw new Error(`askAnchor names an unknown page "${page}"`);
    return { page: page as Area, id, ...classify(id), perNode: comma !== undefined };
  });
}

/** The controls of the presented actions: the action itself and each input. */
export function presentedAnchors(actions: Pick<Action, "id" | "area" | "inputs">[]): Registration[] {
  return actions.flatMap(action => [
    { page: action.area, id: action.id, ...classify(action.id), perNode: false },
    ...Object.keys(action.inputs).map(field => ({ page: action.area, id: `${action.id}.${field}`, ...classify(`${action.id}.${field}`), perNode: false })),
  ]);
}

const key = (registration: Registration): string => `${registration.page}\u0000${registration.id}`;

/** Every registration once, sorted by page then id; a control registered both per node and page-wide is refused. */
export function pageRegistrations(sources: Record<string, string>, actions: Pick<Action, "id" | "area" | "inputs">[]): Registration[] {
  const byKey = new Map<string, Registration>();
  const all = [...presentedAnchors(actions), ...Object.keys(sources).sort().flatMap(path => literalAnchors(sources[path]))];
  for (const registration of all) {
    const seen = byKey.get(key(registration));
    if (seen && seen.perNode !== registration.perNode) {
      throw new Error(`${registration.page}/${registration.id} is registered both per node and page-wide`);
    }
    if (!seen) byKey.set(key(registration), registration);
  }
  return Array.from(byKey.values()).sort((a, b) => a.page.localeCompare(b.page) || a.id.localeCompare(b.id));
}
