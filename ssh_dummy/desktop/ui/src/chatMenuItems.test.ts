import { describe, expect, it } from "vitest";

import { chatMenuEntries, type ChatMenuContext } from "./chatMenuItems";

const noop = () => {};
const on = new Proxy({}, { get: () => noop }) as ChatMenuContext["on"];
const base: ChatMenuContext = { pinned: false, cwd: "/w", canPopOut: true, canContinue: false, sections: [], inSection: false, projects: [], inProject: false, on };

describe("the chat header's menu", () => {
  it("opens with Codex's eight entries in its order, their keys named", () => {
    const entries = chatMenuEntries(base);
    expect(entries.slice(0, 8).map((entry) => entry.label)).toEqual(["Rename", "Pin", "New side chat", "Fork", "Add scheduled task…", "Copy", "Open in new window", "Archive"]);
    expect(entries.slice(0, 8).map((entry) => entry.action ?? null)).toEqual(["renameChat", "pinChat", "sideChat", null, null, null, null, "archiveChat"]);
    expect(entries[8]).toMatchObject({ label: "Mark unread", separator: true });
    expect(entries[entries.length - 1]).toMatchObject({ label: "Delete for good…", danger: true });
  });

  it("says Unpin for a pinned chat, and leaves out what the chat cannot do", () => {
    const entries = chatMenuEntries({ ...base, pinned: true, canPopOut: false, cwd: null });
    expect(entries[1].label).toBe("Unpin");
    expect(entries.map((entry) => entry.label)).not.toContain("Open in new window");
    expect(entries.find((entry) => entry.id === "copy")?.children?.map((child) => child.label)).toEqual(["Copy link", "Copy chat ID"]);
    expect(entries.map((entry) => entry.label)).not.toContain("Continue in a project…");
  });

  it("offers sections and projects only where there are some", () => {
    const entries = chatMenuEntries({ ...base, canContinue: true, sections: [{ id: "s1", name: "Today" }], inSection: true, projects: [{ id: "p1", name: "Web" }], inProject: true });
    expect(entries.map((entry) => entry.label)).toEqual(expect.arrayContaining(["Continue in a project…", "Move to a section", "Move to a project"]));
    expect(entries.find((entry) => entry.id === "section")?.children?.map((child) => child.label)).toEqual(["Today", "A new section…", "Out of its section"]);
    expect(entries.find((entry) => entry.id === "project")?.children?.map((child) => child.label)).toEqual(["Web", "Out of its project"]);
  });
});
