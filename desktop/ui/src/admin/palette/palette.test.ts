import { readFileSync } from "node:fs";
import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminLayout, ModeSwitch } from "../AdminShell";
import { areas, type Area } from "../english";
import { mockPrimary, type Session } from "../transport";
import { closed, commandsFor, filterCommands, opensPalette, press, typed, type PaletteState } from "./commands";
import { minimum, pairs, ratio, tokens } from "./contrast";
import { PaletteView } from "./Palette";
import { palette } from "./strings";

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };
const noop = () => {};
const transport = mockPrimary();
const catalogue = transport.nodes.flatMap(node => transport.catalogue(node.id));
const open: PaletteState = { ...closed, open: true };

describe("T28 keyboard and the command palette", () => {
  it("lists every area and every action of every node", () => {
    for (const node of transport.nodes) {
      const commands = commandsFor(transport.catalogue(node.id));
      for (const area of Object.keys(areas) as Area[]) expect(commands.some(c => c.id === `area:${area}` && c.area === area)).toBe(true);
      for (const action of transport.catalogue(node.id)) {
        const found = commands.filter(c => c.action === action.id);
        expect(found).toHaveLength(1);
        expect(found[0].area).toBe(action.area);
      }
    }
    expect(catalogue.length).toBeGreaterThan(0);
  });

  it("finds a command by any of its words and keeps the catalogue order for an empty query", () => {
    const commands = commandsFor(catalogue);
    expect(filterCommands(commands, "")).toBe(commands);
    for (const action of catalogue) expect(filterCommands(commands, action.label.toUpperCase()).some(c => c.action === action.id)).toBe(true);
    expect(filterCommands(commands, "zzzz-nothing")).toEqual([]);
  });

  it("opens with Ctrl or Cmd and K only", () => {
    const key = { key: "k", ctrlKey: false, metaKey: false, altKey: false, shiftKey: false };
    expect(opensPalette({ ...key, ctrlKey: true })).toBe(true);
    expect(opensPalette({ ...key, metaKey: true, key: "K" })).toBe(true);
    for (const other of [key, { ...key, ctrlKey: true, altKey: true }, { ...key, ctrlKey: true, shiftKey: true }, { ...key, ctrlKey: true, key: "j" }])
      expect(opensPalette(other)).toBe(false);
  });

  it("is driven by the keyboard alone: arrows wrap, Home and End jump, Escape closes, typing restarts", () => {
    let state = press(open, "ArrowDown", 3);
    expect(state.index).toBe(1);
    state = press(press(state, "ArrowDown", 3), "ArrowDown", 3);
    expect(state.index).toBe(0);
    expect(press(state, "ArrowUp", 3).index).toBe(2);
    expect(press(state, "End", 3).index).toBe(2);
    expect(press({ ...state, index: 2 }, "Home", 3).index).toBe(0);
    expect(press(open, "ArrowDown", 0).index).toBe(0);
    expect(typed({ ...open, index: 2 }, "jo")).toEqual({ open: true, query: "jo", index: 0 });
    expect(press(state, "Escape", 3)).toEqual(closed);
    expect(press(closed, "ArrowDown", 3)).toBe(closed);
  });
});

describe("T28 labels", () => {
  const view = (state: PaletteState) => render(h(PaletteView, { commands: commandsFor(catalogue), state, setState: noop, choose: noop }));

  it("renders nothing while closed and a labelled combobox, listbox and status while open", () => {
    expect(view(closed)).toBe("");
    const html = view(open);
    expect(html).toContain('role="dialog"');
    expect(html).toContain('aria-modal="true"');
    expect(html).toContain(`aria-label="${palette.title}"`);
    expect(html).toContain('role="combobox"');
    expect(html).toContain(`aria-label="${palette.input}"`);
    expect(html).toContain('role="listbox"');
    expect(html).toContain('role="status"');
    expect(html.match(/role="option"/g)).toHaveLength(commandsFor(catalogue).length);
    expect(html.match(/aria-selected="true"/g)).toHaveLength(1);
    expect(html).toMatch(/aria-activedescendant="[^"]+-0"/);
  });

  it("says when nothing matches", () => expect(view(typed(open, "zzzz-nothing"))).toContain(palette.none));

  it("gives every control of the shell a name", () => {
    const html = render(h(AdminLayout, { session: admin, transport, phone: false, modes: h(ModeSwitch, { view: "admin", admin: true, select: noop }) }));
    for (const button of html.matchAll(/<button\b[^>]*>(.*?)<\/button>/g)) expect(button[0].replace(/<[^>]*>/g, "") + (button[0].match(/aria-label="[^"]+"/)?.[0] ?? "")).not.toBe("");
    for (const control of html.matchAll(/<(input|select)\b[^>]*>/g)) expect(html).toMatch(/<label\b/);
    expect(html).not.toContain('tabindex="-1"');
    expect(html).toContain("<main");
    expect(html.match(/<nav\b[^>]*aria-label="[^"]+"/g)!.length).toBeGreaterThanOrEqual(2);
  });
});

describe("T28 contrast in both themes", () => {
  const css = readFileSync(new URL("../../styles.css", import.meta.url), "utf8");
  for (const theme of ["light", "dark"] as const) {
    it(`${theme}: text reaches ${minimum}:1 on its surface`, () => {
      const found = tokens(css, theme);
      for (const [text, surface] of pairs) {
        expect(found[text], `${text} in ${theme}`).toBeDefined();
        expect(found[surface], `${surface} in ${theme}`).toBeDefined();
        expect(ratio(found[text], found[surface]), `${text} on ${surface} in ${theme}`).toBeGreaterThanOrEqual(minimum);
      }
    });
  }
  it("measures known values", () => {
    expect(ratio("#000000", "#ffffff")).toBeCloseTo(21, 5);
    expect(ratio("#777777", "#ffffff")).toBeLessThan(minimum);
  });
});
