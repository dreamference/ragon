import { describe, expect, it } from "vitest";
import { areas, type Area } from "../english";
import { mockPrimary, type Action } from "../transport";
import { commandsFor, filterCommands, opensPalette } from "./commands";

const transport = mockPrimary();
const primary = transport.primary;
const catalogue = transport.catalogue(primary);
const commands = commandsFor(catalogue);
const baseKey = { key: "k", ctrlKey: false, metaKey: false, altKey: false, shiftKey: false };

describe("commandsFor", () => {
  it("emits every Admin area followed by the catalogue's actions", () => {
    const areaIds = Object.keys(areas) as Area[];
    expect(commands).toHaveLength(areaIds.length + catalogue.length);
    for (let i = 0; i < areaIds.length; i++) {
      const area = areaIds[i];
      expect(commands[i]).toMatchObject({ id: `area:${area}`, area });
      expect("action" in commands[i]).toBe(false);
    }
    for (let j = 0; j < catalogue.length; j++) {
      const action = catalogue[j];
      expect(commands[areaIds.length + j]).toMatchObject({ id: `action:${action.id}`, area: action.area, action: action.id });
    }
  });

  it("stays empty of areas when the catalogue is empty", () => {
    const areaIds = Object.keys(areas) as Area[];
    expect(commandsFor([])).toHaveLength(areaIds.length);
    for (const command of commandsFor([])) expect(command.id).toMatch(/^area:/);
  });
});

describe("filterCommands", () => {
  it("returns every command for a blank query", () => {
    expect(filterCommands(commands, "")).toEqual(commands);
    expect(filterCommands(commands, "   ")).toEqual(commands);
  });

  it("matches multi-word queries case-insensitively", () => {
    const areaName = (area: Area) => areas[area].toUpperCase();
    const twoWordAreas = (Object.keys(areas) as Area[]).filter(area => areas[area].split(/\s+/).length > 1);
    expect(twoWordAreas.length).toBeGreaterThan(0);
    for (const area of twoWordAreas) {
      expect(filterCommands(commands, areaName(area)).some(command => command.id === `area:${area}`)).toBe(true);
    }
    const [wordA, wordB] = areas[twoWordAreas[0]].toLowerCase().split(/\s+/);
    for (const query of [
      `${wordB.toUpperCase()} ${wordA.toUpperCase()}`,
      `${wordA.toLowerCase()} ${wordB.toUpperCase()}`,
      `${wordA.toUpperCase()} ${wordB.toLowerCase()}`,
    ]) {
      expect(filterCommands(commands, query).some(command => command.id === `area:${twoWordAreas[0]}`)).toBe(true);
    }
    const action: Action = catalogue.find(item => item.label.split(/\s+/).length > 1)!;
    const [first, second] = action.label.toLowerCase().split(/\s+/);
    expect(filterCommands(commands, `${second} ${first}`).some(command => command.action === action.id)).toBe(true);
    expect(filterCommands(commands, "zzz-no-such-command")).toEqual([]);
  });

  it("orders earlier-index matches ahead of later ones", () => {
    // "Start" hits several catalogue actions and no area: they must come back in list order.
    const matched = filterCommands(commands, "start");
    const ids = catalogue
      .filter(action => action.label.toLowerCase().includes("start"))
      .map(action => `action:${action.id}`);
    expect(ids.length).toBeGreaterThan(1);
    expect(matched.map(command => command.id)).toEqual(ids);
    const orders = matched.map(command => commands.indexOf(command));
    for (let i = 1; i < orders.length; i++) expect(orders[i - 1]).toBeLessThan(orders[i]);
  });
});

describe("opensPalette", () => {
  it("accepts Ctrl+K and Cmd+K with an upper or lower K", () => {
    for (const key of ["k", "K"]) {
      expect(opensPalette({ ...baseKey, key, ctrlKey: true })).toBe(true);
      expect(opensPalette({ ...baseKey, key, metaKey: true })).toBe(true);
    }
  });

  it("rejects Alt, Shift, or a missing modifier", () => {
    for (const key of ["k", "K"]) {
      expect(opensPalette({ ...baseKey, key })).toBe(false);
      expect(opensPalette({ ...baseKey, key, ctrlKey: true, altKey: true })).toBe(false);
      expect(opensPalette({ ...baseKey, key, metaKey: true, altKey: true })).toBe(false);
      expect(opensPalette({ ...baseKey, key, ctrlKey: true, shiftKey: true })).toBe(false);
      expect(opensPalette({ ...baseKey, key, metaKey: true, shiftKey: true })).toBe(false);
      expect(opensPalette({ ...baseKey, key, altKey: true })).toBe(false);
      expect(opensPalette({ ...baseKey, key, shiftKey: true })).toBe(false);
      expect(opensPalette({ ...baseKey, key: "j", ctrlKey: true })).toBe(false);
    }
  });
});
