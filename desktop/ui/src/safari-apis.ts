// Rolldown supplies these to the app and its dependencies without modifying the browser globals.
export function canParseUrl(url: string | URL, base?: string | URL): boolean {
  try {
    new URL(url, base);
    return true;
  } catch {
    return false;
  }
}

export function groupBy<T, K extends PropertyKey>(
  items: Iterable<T>,
  keyFor: (item: T, index: number) => K,
): Partial<Record<K, T[]>> {
  const groups: Partial<Record<K, T[]>> = Object.create(null);
  let index = 0;
  for (const item of items) {
    (groups[keyFor(item, index++)] ??= []).push(item);
  }
  return groups;
}

/** A private CSSOM rule list for Mermaid to populate and serialise. */
export function mermaidStyleSheet(): CSSStyleSheet {
  try {
    return new CSSStyleSheet();
  } catch {
    // WebKit 15.4 exposes the type but only creates sheets for style elements.
    const element = document.createElement("style");
    element.media = "not all";
    document.head.append(element);
    const sheet = element.sheet;
    element.remove();
    if (!sheet) throw new Error("Could not initialise the diagram stylesheet");
    return sheet;
  }
}
