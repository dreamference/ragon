import { describe, expect, it } from "vitest";
import { areas } from "./english";
import { adminHref, areaGroups, matchesArea, readAdminRoute } from "./navigation";

describe("Admin area routing", () => {
  it("keeps every destination once, Dashboard first", () => {
    const destinations = Object.values(areaGroups).flat();
    expect(destinations[0]).toBe("dashboard");
    expect(destinations.slice().sort()).toEqual(Object.keys(areas).sort());
    expect(matchesArea("mail", areas.mail, "INDEX mail")).toBe(true);
    expect(matchesArea("mail", areas.mail, "mail logs")).toBe(false);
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
