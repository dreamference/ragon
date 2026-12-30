// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { areas } from "../english";
import type { Action, AdminTransport, NodeInfo } from "../transport";
import { loadAdminLocale, setAdminLocale, translate } from "../../i18n";
import { locateControl } from "./AskBox";
import type { AskReferenceEntry, AskTarget } from "./port";
import { ReferenceSearch, hitTargets, knownControl, searchReference } from "./ReferenceSearch";
import { resolveTarget, type ResolvedTarget } from "./resolve";
import { askText } from "./text";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const primaryNode: NodeInfo = { id: "node-a", name: "Primary node", state: "online" };
const { t } = askText("en");
type TargetHit = ResolvedTarget & { label?: string };

const sampleEntries: readonly AskReferenceEntry[] = [
  { id: "backups", page: "backups", label: "Backups", text: "Archive snapshots and retention" },
  { id: "backup.schedule", page: "backups", label: "Backup schedule", text: "Daily window" },
  { id: "storage.clean", page: "storage", label: "Clean cache", text: "Free backup space" },
  { id: "node.drain", page: "nodes", pages: ["nodes", "dashboard"], label: "Drain workload" },
  { id: "internal.rotate", label: "Rotate internal ticket", text: "Unpresented maintenance action" },
];

function resolverFor(allowedAreas?: ReadonlySet<string>, blockedControls?: ReadonlySet<string>) {
  return (target: AskTarget): TargetHit | null => {
    if (allowedAreas && !allowedAreas.has(target.area)) return null;
    if (target.control && blockedControls?.has(target.control)) return null;
    const place = target.control ? `${areas[target.area]} → ${target.control}` : areas[target.area];
    return { area: target.area, node: primaryNode, control: target.control, place };
  };
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function setSearchInput(input: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set;
  act(() => {
    if (setter) setter.call(input, value);
    else input.value = value;
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
    input.dispatchEvent(new window.Event("change", { bubbles: true }));
  });
}

describe("ReferenceSearch helpers", () => {
  it("matches every query word case-insensitively and ranks label hits ahead of text or id hits", () => {
    expect(searchReference(sampleEntries, "")).toEqual([]);
    expect(searchReference(sampleEntries, "   ")).toEqual([]);
    expect(searchReference(sampleEntries, "  BACKUP  ").map((e) => e.id)).toEqual(["backups", "backup.schedule", "storage.clean"]);
    expect(searchReference(sampleEntries, "schedule window").map((e) => e.id)).toEqual(["backup.schedule"]);
    expect(searchReference(sampleEntries, "drain node.drain").map((e) => e.id)).toEqual(["node.drain"]);
    expect(searchReference(sampleEntries, "backup missing")).toEqual([]);
  });

  it("resolves knownControl across primary and secondary pages while rejecting page-less entries", () => {
    const lookup = knownControl(sampleEntries);
    expect(knownControl(undefined)("backups", "backup.schedule")).toBeUndefined();
    expect(lookup("backups", "backup.schedule")).toBe("Backup schedule");
    expect(lookup("nodes", "node.drain")).toBe("Drain workload");
    expect(lookup("dashboard", "node.drain")).toBe("Drain workload");
    expect(lookup("storage", "node.drain")).toBeUndefined();
    expect(lookup("backups", "internal.rotate")).toBeUndefined();
  });

  it("maps page entries to area targets, control entries to control targets, and drops page-less entries", () => {
    expect(hitTargets(sampleEntries, "backup")).toEqual([
      { area: "backups" }, { area: "backups", control: "backup.schedule" }, { area: "storage", control: "storage.clean" },
    ]);
    expect(hitTargets(sampleEntries, "rotate")).toEqual([]);
  });
});

describe("ReferenceSearch component", () => {
  it("bug #5784: search_finds_control_by_its_localized_label", async () => {
    await loadAdminLocale("de");
    setAdminLocale("de");
    try {
      const entries: AskReferenceEntry[] = [
        { id: "storage.clean", page: "storage", label: "storage clean" },
      ];
      const action: Action = {
        id: "storage.clean", area: "storage", label: translate("Safe clean-up"), risk: "change",
        inputs: {}, effect: () => "", command: () => "",
      };
      const transport = { nodes: [primaryNode], catalogue: () => [action] } as unknown as AdminTransport;
      const go = vi.fn<(target: TargetHit) => void>();
      const resolve = (target: AskTarget): TargetHit | null => {
        const destination = resolveTarget(transport, target, primaryNode, knownControl(entries));
        return destination && { ...destination, label: destination.place.split(" → ")[1] };
      };
      act(() => root.render(<ReferenceSearch entries={entries} t={askText("de").t} resolve={resolve} go={go} />));
      const input = host.querySelector<HTMLInputElement>('[data-testid="ask-search-input"]')!;
      setSearchInput(input, "Sicheres Bereinigen");
      const hit = host.querySelector<HTMLButtonElement>('[data-testid="ask-search-hit"]');
      expect(hit?.dataset.control).toBe("storage.clean");
      expect(hit?.textContent).toContain("Sicheres Bereinigen");
      act(() => hit!.click());

      const page = document.createElement("section");
      const control = page.appendChild(document.createElement("button"));
      control.textContent = "Sicheres Bereinigen";
      vi.spyOn(control, "getClientRects").mockReturnValue({ length: 1 } as DOMRectList);
      expect(locateControl(page, go.mock.calls[0][0])).toBe(control);
      const referenceOnly = knownControl([{ id: "storage.clean", page: "storage", label: "Safe clean-up" }]);
      expect(referenceOnly("storage", "storage.clean")).toBe("Sicheres Bereinigen");
      setSearchInput(input, "storage clean");
      expect(host.querySelector<HTMLButtonElement>('[data-testid="ask-search-hit"]')?.dataset.control).toBe("storage.clean");
    } finally {
      setAdminLocale("en");
    }
  });

  it("renders labelled input and filtered usual pages, omitting nav when none resolve", () => {
    const go = vi.fn<(target: TargetHit) => void>();
    act(() => root.render(<ReferenceSearch entries={sampleEntries} t={t} resolve={resolverFor(new Set(["dashboard", "audit"]))} go={go} />));
    const labelId = host.querySelector<HTMLElement>('[data-testid="ask-search"]')?.getAttribute("aria-labelledby");
    expect(labelId).toBeTruthy();
    expect(host.querySelector(`#${CSS.escape(labelId!)}`)?.textContent).toContain("Search the Admin reference");
    expect(host.querySelector(".ask-search-hits")).toBeNull();
    expect(host.querySelector('[role="status"]')).toBeNull();
    const usual = Array.from(host.querySelectorAll<HTMLButtonElement>('[data-testid="ask-usual-page"]'));
    expect(usual.map((btn) => btn.textContent)).toEqual(["Dashboard", "Audit"]);
    act(() => usual[1].click());
    expect(go).toHaveBeenCalledWith({ area: "audit", node: primaryNode, control: undefined, place: "Audit" });
    act(() => root.render(<ReferenceSearch entries={undefined} t={t} resolve={() => null} go={go} />));
    expect(host.querySelector("nav.ask-usual")).toBeNull();
  });

  it("renders resolved hits up to six, shows empty status when unmatched, truncates at 256 chars, and calls go", () => {
    const manyEntries: AskReferenceEntry[] = Array.from({ length: 8 }, (_, idx) => ({
      id: `jobs.item-${idx}`, page: "jobs", label: `Queue item ${idx}`,
    }));
    const go = vi.fn<(target: TargetHit) => void>();
    act(() => root.render(<ReferenceSearch entries={manyEntries} t={t} resolve={resolverFor(undefined, new Set(["jobs.item-1"]))} go={go} />));
    const input = host.querySelector<HTMLInputElement>('[data-testid="ask-search-input"]')!;
    setSearchInput(input, "   ");
    expect(host.querySelector('[role="status"]')).toBeNull();
    setSearchInput(input, "queue");
    const hitButtons = Array.from(host.querySelectorAll<HTMLButtonElement>('[data-testid="ask-search-hit"]'));
    expect(hitButtons).toHaveLength(6);
    expect(hitButtons.map((btn) => btn.dataset.control)).not.toContain("jobs.item-1");
    expect(hitButtons[0].textContent).toBe("Go to Jobs → jobs.item-0");
    act(() => hitButtons[0].click());
    expect(go).toHaveBeenCalledWith({ area: "jobs", node: primaryNode, control: "jobs.item-0", place: "Jobs → jobs.item-0" });
    setSearchInput(input, "q".repeat(300));
    expect(input.value).toHaveLength(256);
    expect(host.querySelector('[role="status"]')?.textContent).toBe("Nothing in the reference matches.");
  });
});
