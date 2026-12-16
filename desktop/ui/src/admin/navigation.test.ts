import { describe, expect, it, vi } from "vitest";
import { areas } from "./english";
import { adminHref, areaGroups, matchesArea, navigateAdmin, principalChanged, readAdminRoute } from "./navigation";

describe("Admin area routing", () => {
  it("keeps every destination once, Dashboard first", () => {
    const destinations = Object.values(areaGroups).flat();
    expect(destinations[0]).toBe("dashboard");
    expect(destinations.slice().sort()).toEqual(Object.keys(areas).sort());
    expect(matchesArea("mail", areas.mail, "INDEX mail")).toBe(true);
    expect(matchesArea("mail", areas.mail, "mail logs")).toBe(false);
  });

  it("keeps the initial deep link but replaces an established account's Admin route on a switch", () => {
    expect(principalChanged(null, "sample-admin")).toBe(false);
    expect(principalChanged("sample-admin", "sample-admin")).toBe(false);
    expect(principalChanged("sample-admin", null)).toBe(true);
    expect(principalChanged("sample-admin", "sample-other-admin")).toBe(true);

    const state = {};
    const replaceState = vi.fn();
    const pushState = vi.fn();
    const dispatchEvent = vi.fn();
    vi.stubGlobal("window", {
      location: { href: "https://example.test/work/?admin=audit&target=member&keep=1#work" },
      history: { state, replaceState, pushState },
      dispatchEvent,
    });
    try {
      navigateAdmin(null, "replace");
      expect(replaceState).toHaveBeenCalledWith(state, "", "https://example.test/work/?keep=1#work");
      expect(pushState).not.toHaveBeenCalled();
      expect(dispatchEvent).toHaveBeenCalledOnce();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("restores area and target while preserving unrelated URL state", () => {
    const page = new URL("https://example.test/work/?keep=1#work");
    const route = { area: "audit", target: "member & backup" } as const;
    const addressed = new URL(adminHref(page, route));
    expect(readAdminRoute(addressed.search)).toEqual(route);
    expect(addressed.hash).toBe("#work");
    expect(adminHref(addressed, null)).toBe(page.href);
    expect(readAdminRoute("?target=member")).toBeNull();
    expect(readAdminRoute("?admin=constructor")).toEqual({ area: "dashboard", target: undefined });
  });
});
