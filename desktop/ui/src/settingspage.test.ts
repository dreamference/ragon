// Settings as a page (R17, R29–R35): its groups and search, the folded pages, the keys of one action.

import { describe, expect, it } from "vitest";

import { changedKeys, configChoice, settingsNavigation, settingsPageOf, APPROVAL_POLICIES } from "./SettingsDialog";
import { KEYMAP, matches, setOverrides, keyAction, conflicts } from "./keymap";

describe("the Settings navigation", () => {
  it("lists the groups in Codex's order, ours last", () => {
    expect(settingsNavigation("", true).map((entry) => entry.group)).toEqual(["Personal", "Integrations", "Coding", "Archived"]);
    expect(settingsNavigation("", true).flatMap((entry) => entry.pages.map((page) => page.label))).toEqual(expect.arrayContaining(["Notifications", "Connections", "Hooks", "Import"]));
  });

  it("keeps Codex's order inside Personal", () => {
    const personal = settingsNavigation("", true)[0].pages.map((page) => page.label);
    expect(personal.slice(0, 7)).toEqual(["General", "Appearance", "Voice", "Configuration", "Personalization", "Mini & Pets", "Keyboard shortcuts"]);
  });

  it("has no page for what folded into others", () => {
    const labels = settingsNavigation("", true).flatMap((entry) => entry.pages.map((page) => page.label));
    for (const gone of ["Project and terminal", "Memories", "Node"]) expect(labels).not.toContain(gone);
  });

  it("a search leaves only the matching page and drops empty groups", () => {
    expect(settingsNavigation("worktree", true).map((entry) => [entry.group, entry.pages.map((page) => page.label)])).toEqual([["Coding", ["Worktrees"]]]);
  });

  it("a search finds a page by one of its settings", () => {
    const find = (query: string) => settingsNavigation(query, true).flatMap((entry) => entry.pages.map((page) => page.label));
    expect(find("draft")).toEqual(["Git"]);
    expect(find("follow-up")).toEqual(["General"]);
    expect(find("auto-delete")).toEqual(["Worktrees"]);
  });

  it("a browser build leaves out the desktop-only pages", () => {
    const labels = settingsNavigation("", false).flatMap((entry) => entry.pages.map((page) => page.label));
    expect(labels).not.toContain("Worktrees");
    expect(labels).toContain("General");
  });

  it("an old link to a folded page lands on the page that holds it", () => {
    expect(settingsPageOf("notifications")).toBe("notifications");
    expect(settingsPageOf("node")).toBe("connections");
    expect(settingsPageOf("project")).toBe("general");
    expect(settingsPageOf("memories")).toBe("personalization");
    expect(settingsPageOf("nothing")).toBeNull();
  });
});

describe("Configuration", () => {
  it("reads a choice only when it is one the page offers", () => {
    expect(configChoice({ approval_policy: "never" }, "approval_policy", APPROVAL_POLICIES, "on-request")).toBe("never");
    expect(configChoice({ approval_policy: "untrusted" }, "approval_policy", APPROVAL_POLICIES, "on-request")).toBe("on-request");
    expect(configChoice({}, "approval_policy", APPROVAL_POLICIES, "on-request")).toBe("on-request");
  });
});

describe("several keys for one action (R34)", () => {
  it("adds, replaces and removes a key", () => {
    expect(changedKeys(["Ctrl+B"], null, "Ctrl+Alt+B")).toEqual(["Ctrl+B", "Ctrl+Alt+B"]);
    expect(changedKeys(["Ctrl+B", "Ctrl+Alt+B"], 0, "Ctrl+Shift+B")).toEqual(["Ctrl+Shift+B", "Ctrl+Alt+B"]);
    expect(changedKeys(["Ctrl+B", "Ctrl+Alt+B"], 1, null)).toEqual(["Ctrl+B"]);
    expect(changedKeys(["Ctrl+B"], 0, null)).toEqual([]);
  });

  it("both keys trigger the action, and a cleared action triggers on none", () => {
    const id = "toggleSidebar";
    const event = (key: string, extra: object = {}) => ({ key, ctrlKey: true, shiftKey: false, altKey: false, metaKey: false, ...extra });
    setOverrides({ [id]: ["Ctrl+B", "Ctrl+Alt+B"] });
    expect(matches(event("b"), keyAction(id))).toBe(true);
    expect(matches(event("b", { altKey: true }), keyAction(id))).toBe(true);
    setOverrides({ [id]: [] });
    expect(matches(event("b"), keyAction(id))).toBe(false);
    setOverrides({});
    expect(conflicts(KEYMAP)).toEqual([]);
  });

  it("says what each shortcut does, never a bare noun or direction (tracker #976)", () => {
    const labels = new Set(KEYMAP.map((action) => action.label));
    for (const bare of ["New window", "Settings", "Back", "Forward", "Font size bigger", "Full screen", "New chat", "Quick chat", "Next chat", "New line", "Review", "Full view", "Browser back", "Comment mode"]) expect(labels, bare).not.toContain(bare);
    expect(labels.size).toBe(KEYMAP.length);
  });

  it("uses Codex's names for the actions it also lists", () => {
    const labels = new Set(KEYMAP.map((action) => action.label));
    for (const name of ["Mark as unread", "Toggle pin", "Next chat needing attention", "Go to recent chat 1", "Select effort", "Approve request", "Copy deeplink", "Show keyboard shortcuts", "Open command menu"]) expect(labels).toContain(name);
  });
});
