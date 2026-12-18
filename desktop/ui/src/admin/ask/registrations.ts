// The page side of the Ask Ragon reference (spec §18.2): every control the Admin pages register, read from the
// pages themselves. Two sources, nothing typed by hand:
//  - the actions the shell presents (production.ts `presentedActions` and `registeredCatalogueActions`): the action's
//    own button and one control per input (`<action>.<field>`), on the action's area; ActionForm, CatalogueForms and
//    the Developer page anchor these;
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
  /** One element per row of a list (`askRow`, `data-ask-row`): a destination names the row's object. */
  perRow?: boolean;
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

// askAnchor(page, id[, node]) and askRow(page, id, row[, node]): a node argument makes the control per node.
const CALL = /\bask(?:Anchor\(\s*"([a-zA-Z]+)",\s*"([^"`$]+)"\s*(,)?|Row\(\s*"([a-zA-Z]+)",\s*"([^"`$]+)",\s*[^,()]+(,)?)/g;

/** The literal `askAnchor` and `askRow` calls of one source file. */
export function literalAnchors(source: string): Registration[] {
  return Array.from(source.matchAll(CALL), ([, anchorPage, anchorId, anchorNode, rowPage, rowId, rowNode]) => {
    const page = anchorPage ?? rowPage;
    const id = anchorId ?? rowId;
    if (!Object.hasOwn(areas, page)) throw new Error(`askAnchor names an unknown page "${page}"`);
    return rowPage === undefined
      ? { page: page as Area, id, ...classify(id), perNode: anchorNode !== undefined }
      : { page: page as Area, id, ...classify(id), perNode: rowNode !== undefined, perRow: true };
  });
}

/**
 * The pages the shell builds from their own controls (each registered by a literal askAnchor or askRow call) rather
 * than from one form per catalogue action.
 */
export const CUSTOM_PAGES: ReadonlySet<Area> = new Set<Area>(
  ["jobs", "accounts", "keys", "audit", "backups", "energy", "forge", "host", "sidecars", "server", "labs"]);

/** The catalogue actions a custom page still shows as a form (ActionForm), by page. */
export const CUSTOM_FORMS: Readonly<Partial<Record<Area, readonly string[]>>> = {
  server: ["server.start", "server.stop"],
  forge: ["forge.on", "forge.off"],
};

/** The areas whose runtime catalogue cards (`catalogueForms`) are registered as Ask targets. */
export const CATALOGUE_FORM_AREAS: ReadonlySet<Area> = new Set<Area>(["models"]);

/** Actions of a form page that the page drives with its own controls instead: literal anchors, no form fields. */
export const OWN_CONTROLS: ReadonlySet<string> = new Set([
  "services.restart", "night.status", "night.enable", "night.pause", "night.resume", "node.reboot", "node.shutdown",
  "storage.usage", "storage.clean",
  "settings.get", "settings.set",
  "placement.show", "placement.set", "node.drain", "node.undrain", "node.primary"]);

/**
 * Whether the action reaches its page as a form whose button and inputs carry computed anchors: every action of a
 * form page (the generic pages, the dashboard's and the Developer page's cards, and the registered catalogue-card
 * areas) and the forms a custom page names.
 */
export const presentedAsForm = (action: Pick<Action, "id" | "area" | "catalogueForm">): boolean =>
  (!action.catalogueForm || CATALOGUE_FORM_AREAS.has(action.area))
  && !OWN_CONTROLS.has(action.id)
  && (!CUSTOM_PAGES.has(action.area) || (CUSTOM_FORMS[action.area] ?? []).includes(action.id));

/** The controls of the actions presented as forms: the action itself (its button) and each input. */
export function presentedAnchors(actions: Pick<Action, "id" | "area" | "inputs" | "catalogueForm">[]): Registration[] {
  return actions.filter(presentedAsForm).flatMap(action => [
    { page: action.area, id: action.id, ...classify(action.id), perNode: false },
    ...Object.keys(action.inputs).map(field => ({ page: action.area, id: `${action.id}.${field}`, ...classify(`${action.id}.${field}`), perNode: false })),
  ]);
}

const key = (registration: Registration): string => `${registration.page}\u0000${registration.id}`;

/** Every registration once, sorted by page then id; a control registered both per node and page-wide is refused. */
export function pageRegistrations(
  sources: Record<string, string>,
  actions: Pick<Action, "id" | "area" | "inputs" | "catalogueForm">[],
): Registration[] {
  const byKey = new Map<string, Registration>();
  const all = [...presentedAnchors(actions), ...Object.keys(sources).sort().flatMap(path => literalAnchors(sources[path]))];
  for (const registration of all) {
    const seen = byKey.get(key(registration));
    if (seen && seen.perNode !== registration.perNode) {
      throw new Error(`${registration.page}/${registration.id} is registered both per node and page-wide`);
    }
    if (seen && Boolean(seen.perRow) !== Boolean(registration.perRow)) {
      throw new Error(`${registration.page}/${registration.id} is registered both per row and once`);
    }
    if (!seen) byKey.set(key(registration), registration);
  }
  return Array.from(byKey.values()).sort((a, b) => a.page.localeCompare(b.page) || a.id.localeCompare(b.id));
}
