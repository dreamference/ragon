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
