import { areas, type Area } from "./english";

const routeEvent = "admin-route-change";

export const areaGroups = {
  overview: ["dashboard", "jobs", "usage", "monitor", "audit", "traces"],
  infrastructure: ["server", "models", "nodes", "host", "services", "storage", "energy", "updates"],
  access: ["accounts", "remote", "keys"],
  integrations: ["messengers", "forge", "adapters", "mail", "sidecars"],
  operations: ["backups", "night", "settings", "labs", "developer"],
} as const satisfies Record<string, readonly Area[]>;

export function readAdminRoute(search: string): { area: Area; target?: string } | null {
  const params = new URLSearchParams(search);
  const area = params.get("admin");
  if (area === null) return null;
  return { area: Object.hasOwn(areas, area) ? area as Area : "dashboard", target: params.get("target") || undefined };
}

export function adminHref(location: URL, route: ReturnType<typeof readAdminRoute>): string {
  const url = new URL(location);
  if (route) {
    url.searchParams.set("admin", route.area);
    if (route.target) url.searchParams.set("target", route.target);
    else url.searchParams.delete("target");
  } else if (url.searchParams.has("admin")) {
    url.searchParams.delete("admin");
    url.searchParams.delete("target");
  }
  return url.href;
}

export function principalChanged(previous: string | null, current: string | null): boolean {
  return previous !== null && previous !== current;
}

export function adminLocation() {
  return typeof window === "undefined" ? "" : window.location.search;
}

export function watchAdminRoute(update: () => void) {
  window.addEventListener("popstate", update);
  window.addEventListener(routeEvent, update);
  return () => {
    window.removeEventListener("popstate", update);
    window.removeEventListener(routeEvent, update);
  };
}

export function navigateAdmin(route: ReturnType<typeof readAdminRoute>, mode: "push" | "replace" = "push") {
  const url = adminHref(new URL(window.location.href), route);
  if (window.location.href === url) return;
  if (mode === "replace") window.history.replaceState(window.history.state, "", url);
  else window.history.pushState(window.history.state, "", url);
  window.dispatchEvent(new Event(routeEvent));
}

export function matchesArea(area: Area, label: string, query: string): boolean {
  const haystack = `${label} ${area}`.toLocaleLowerCase();
  return query.toLocaleLowerCase().trim().split(/\s+/).every(word => haystack.includes(word));
}
