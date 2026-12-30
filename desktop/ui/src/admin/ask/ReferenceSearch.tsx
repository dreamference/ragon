// Local reference search and the usual pages (spec ADMIN_UI §18.2 "Fail in place"): it reads only the
// installed reference, so it works while the model is busy or down. Every hit is a trusted destination:
// it resolves against the live catalogue and reference first, and an entry that does not resolve is left out.
import { useId, useState } from "react";
import { areas, type Area } from "../english";
import { translate } from "../../i18n";
import type { ResolvedTarget } from "./resolve";
import type { AskReferenceEntry, AskTarget } from "./port";
import type { AskT } from "./text";

const usualPages: Area[] = ["dashboard", "jobs", "audit"];
const maxHits = 6;

function referenceLabel(entry: AskReferenceEntry): string {
  return entry.page && entry.id === entry.page ? areas[entry.page] : translate(entry.label);
}

/** Match displayed labels, English aliases, reference text and IDs, ranking label matches first. */
export function searchReference(entries: readonly AskReferenceEntry[], query: string,
  displayedLabel?: (entry: AskReferenceEntry) => string | undefined): AskReferenceEntry[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return [];
  const scored: [number, AskReferenceEntry][] = [];
  for (const entry of entries) {
    const labels = [entry.label, referenceLabel(entry), displayedLabel?.(entry) ?? ""]
      .map(label => label.toLowerCase());
    const all = [...labels, (entry.text ?? "").toLowerCase(), entry.id.toLowerCase()].join(" ");
    if (!words.every(word => all.includes(word))) continue;
    scored.push([words.filter(word => labels.some(label => label.includes(word))).length, entry]);
  }
  return scored.sort((a, b) => b[0] - a[0]).map(([, entry]) => entry);
}

/**
 * The label of a control the installed reference places on `page`, else undefined. An entry without a page
 * (an action no page presents) is never a control of any page.
 */
export function knownControl(entries: readonly AskReferenceEntry[] | undefined) {
  return (page: Area, control: string): string | undefined => {
    const entry = entries?.find(entry => entry.id === control
      && entry.page !== undefined && (entry.page === page || (entry.pages ?? []).includes(page)));
    return entry && referenceLabel(entry);
  };
}

/** Where each search hit goes: its own page (the page itself for a page entry); page-less entries go nowhere. */
function entryTarget(entry: AskReferenceEntry): AskTarget | undefined {
  if (!entry.page) return undefined;
  return entry.id === entry.page ? { area: entry.page } : { area: entry.page, control: entry.id };
}

export function hitTargets(entries: readonly AskReferenceEntry[], query: string): AskTarget[] {
  return searchReference(entries, query).flatMap(entry => entryTarget(entry) ?? []);
}

export function ReferenceSearch({ entries, t, resolve, go }: {
  entries: readonly AskReferenceEntry[] | undefined; t: AskT;
  resolve(target: AskTarget): (ResolvedTarget & { label?: string }) | null;
  go(target: ResolvedTarget & { label?: string }): void;
}) {
  const [query, setQuery] = useState("");
  const id = useId();
  const destinations = new Map<AskReferenceEntry, ResolvedTarget & { label?: string }>();
  if (query.trim()) {
    for (const entry of entries ?? []) {
      const target = entryTarget(entry);
      const destination = target && resolve(target);
      if (destination) destinations.set(entry, destination);
    }
  }
  const hits = searchReference([...destinations.keys()], query, entry => destinations.get(entry)?.place)
    .slice(0, maxHits).map(entry => destinations.get(entry)!);
  const pages = usualPages.flatMap(page => {
    const resolved = resolve({ area: page });
    return resolved ? [resolved] : [];
  });
  return <section className="ask-search" data-testid="ask-search" aria-labelledby={`${id}-label`}>
    <label id={`${id}-label`}>{t("admin.ask.search.label")}
      <input type="search" data-testid="ask-search-input" dir="auto" value={query} autoComplete="off"
        onChange={event => setQuery(event.target.value.slice(0, 256))} /></label>
    {query.trim() && (hits.length
      ? <ul className="ask-search-hits">{hits.map(hit => <li key={`${hit.area}/${hit.control ?? ""}`}>
          <button type="button" className="ask-link" data-testid="ask-search-hit" data-area={hit.area} data-control={hit.control}
            onClick={() => go(hit)}>{t("admin.ask.goTo", { place: hit.place })}</button></li>)}</ul>
      : <p className="ask-note" role="status">{t("admin.ask.search.none")}</p>)}
    {pages.length > 0 && <nav aria-label={t("admin.ask.search.usual")} className="ask-usual">
      {pages.map(page => <button type="button" key={page.area} className="ask-link" data-testid="ask-usual-page"
        onClick={() => go(page)}>{page.place}</button>)}</nav>}
  </section>;
}
