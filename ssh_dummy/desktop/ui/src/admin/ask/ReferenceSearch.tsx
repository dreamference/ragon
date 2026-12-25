// Local reference search and the usual pages (spec ADMIN_UI §18.2 "Fail in place"): it reads only the
// installed reference, so it works while the model is busy or down. Every hit is a trusted destination:
// it resolves against the live catalogue and reference first, and an entry that does not resolve is left out.
import { useId, useState } from "react";
import type { Area } from "../english";
import type { ResolvedTarget } from "./resolve";
import type { AskReferenceEntry, AskTarget } from "./port";
import type { AskT } from "./text";

const usualPages: Area[] = ["dashboard", "jobs", "audit"];
const maxHits = 6;

/** Entries whose label, text or id contain every word of the query, best (label) matches first. */
export function searchReference(entries: readonly AskReferenceEntry[], query: string): AskReferenceEntry[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return [];
  const scored: [number, AskReferenceEntry][] = [];
  for (const entry of entries) {
    const label = entry.label.toLowerCase();
    const all = `${label} ${(entry.text ?? "").toLowerCase()} ${entry.id.toLowerCase()}`;
    if (!words.every(word => all.includes(word))) continue;
    scored.push([words.filter(word => label.includes(word)).length, entry]);
  }
  return scored.sort((a, b) => b[0] - a[0]).map(([, entry]) => entry);
}

/**
 * The label of a control the installed reference places on `page`, else undefined. An entry without a page
 * (an action no page presents) is never a control of any page.
 */
export function knownControl(entries: readonly AskReferenceEntry[] | undefined) {
  return (page: Area, control: string): string | undefined => entries?.find(entry => entry.id === control
    && entry.page !== undefined && (entry.page === page || (entry.pages ?? []).includes(page)))?.label;
}

/** Where each search hit goes: its own page (the page itself for a page entry); page-less entries go nowhere. */
export function hitTargets(entries: readonly AskReferenceEntry[], query: string): AskTarget[] {
  return searchReference(entries, query).flatMap(entry => !entry.page ? []
    : [entry.id === entry.page ? { area: entry.page } : { area: entry.page, control: entry.id }]);
}

export function ReferenceSearch({ entries, t, resolve, go }: {
  entries: readonly AskReferenceEntry[] | undefined; t: AskT;
  resolve(target: AskTarget): (ResolvedTarget & { label?: string }) | null;
  go(target: ResolvedTarget & { label?: string }): void;
}) {
  const [query, setQuery] = useState("");
  const id = useId();
  const hits = hitTargets(entries ?? [], query).flatMap(target => {
    const resolved = resolve(target);
    return resolved ? [resolved] : [];
  }).slice(0, maxHits);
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
