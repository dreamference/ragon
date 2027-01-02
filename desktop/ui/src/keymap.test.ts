// The keymap (DESKTOP_PARITY §5 "Keymap"): §2.19 as JSON, no binding shared by two actions in one
// context, and the table and the code agree on which actions have a handler.
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import guide from "../../../docs/dev/desktop.md?raw";
import electronSpec from "../../../specs/DREAMFERENCE_RAGON_DESKTOP_ELECTRON.md?raw";
import { KEYMAP, chordOf, conflicts, keyAction, keyLabel, matches, matchesChord, parseChord, setMacKeys, setOverrides, shortcutLabel } from "./keymap";

// The table as Linux and Windows read it, whatever machine runs the tests; the Mac's own test sets it.
beforeEach(() => setMacKeys(false));
afterEach(() => setMacKeys(false));

// The UI's sources as text, to find the actions their handlers name.
const sources = import.meta.glob(["./*.tsx", "./*.ts", "!./*.test.ts"], { query: "?raw", import: "default", eager: true }) as Record<string, string>;

function handled(): Set<string> {
  const ids = new Set<string>();
  for (const [file, text] of Object.entries(sources)) {
    if (file.endsWith("keymap.ts")) continue;
    for (const match of text.matchAll(/(?:keyAction|shortcutLabel)\("([A-Za-z0-9]+)"\)/g)) ids.add(match[1]);
  }
  return ids;
}

const key = (k: string, mods: Partial<{ ctrlKey: boolean; shiftKey: boolean; altKey: boolean; metaKey: boolean }> = {}) =>
  ({ key: k, ctrlKey: false, shiftKey: false, altKey: false, metaKey: false, ...mods });

describe("the keymap", () => {
  it("holds §2.19's table: every group, unique ids, and no two actions sharing a binding in one context", () => {
    expect(new Set(KEYMAP.map((action) => action.group))).toEqual(new Set(["General", "Chats", "Input", "Workspace"]));
    expect(new Set(KEYMAP.map((action) => action.id)).size).toBe(KEYMAP.length);
    expect(conflicts()).toEqual([]);
    // Every action says in one short sentence what it does, for its row in Settings (tracker #968).
    for (const action of KEYMAP) expect(action.note, action.id).toMatch(/^[A-Z].{8,58}\.$/);
    expect(conflicts([...KEYMAP, { ...keyAction("newChat"), id: "clash" }])).toEqual(["Ctrl+N in global: newChat and clash", "Ctrl+Shift+O in global: newChat and clash"]);
    // Spot checks against §2.19.
    expect(keyAction("commandMenu").keys).toEqual(["Ctrl+Shift+P", "Ctrl+K"]);
    expect(keyAction("modelPicker").keys).toEqual(["Ctrl+Shift+M"]);
    expect(keyAction("restorePrompt").keys).toEqual(["ArrowUp"]);
    expect(keyAction("environmentAction1").keys).toEqual(["Super+Shift+D"]);
    expect(keyAction("viewAsk").keys).toEqual(["Alt+Shift+1"]);
    // Codex's number keys: Alt+1..9 chats, Ctrl+1..9 tabs; Ctrl+Shift+B the browser panel.
    expect(keyAction("goToChat3").keys).toEqual(["Alt+3"]);
    expect(keyAction("focusTab2").keys).toEqual(["Ctrl+2"]);
    expect(keyAction("toggleBrowser").keys).toEqual(["Ctrl+Shift+B"]);
    expect(keyAction("cycleLayout").keys).toEqual(["Ctrl+Alt+Shift+B"]);
    // The vendor's other bindings for the same actions (its commands reference, Linux; §9.3).
    expect(keyAction("redoAction").keys).toEqual(["Ctrl+Shift+Z", "Ctrl+Y"]);
    expect(keyAction("closeTab").keys).toEqual(["Ctrl+W", "Ctrl+F4"]);
    expect(keyAction("newChat").keys).toEqual(["Ctrl+N", "Ctrl+Shift+O"]);
    expect(keyAction("previousChat").keys).toEqual(["Ctrl+Shift+[", "Ctrl+Shift+Tab", "Ctrl+PageUp"]);
    expect(keyAction("nextChat").keys).toEqual(["Ctrl+Shift+]", "Ctrl+Tab", "Ctrl+PageDown"]);
    expect(keyAction("clearTerminal").keys).toEqual(["Ctrl+L", "Ctrl+K"]);
    expect(keyAction("fontBigger").keys).toEqual(["Ctrl+Shift+=", "Ctrl+=", "Ctrl++"]);
    expect(keyAction("previewReloadHard")).toMatchObject({ keys: ["Ctrl+Shift+R"], context: "preview", status: "built" });
  });

  it("marks built exactly the actions the UI handles", () => {
    const ids = handled();
    const built = KEYMAP.filter((action) => action.status === "built").map((action) => action.id).sort();
    expect([...ids].filter((id) => KEYMAP.some((action) => action.id === id)).sort()).toEqual(built);
    for (const id of ids) expect(() => keyAction(id)).not.toThrow();
  });

  it("#5774 matches layout-produced punctuation without shadowing shifted bindings", () => {
    const controlShift = { ctrlKey: true, shiftKey: true };
    expect(matches(key("[", controlShift), keyAction("previousChat"))).toBe(true);
    expect(matches(key("[", controlShift), keyAction("back"))).toBe(false);
    expect(matches(key("{", controlShift), keyAction("previousChat"))).toBe(true);
    expect(matches(key("{", controlShift), keyAction("back"))).toBe(false);
    const altGraph = { ...key("[", { ctrlKey: true, altKey: true }), getModifierState: (name: string) => name === "AltGraph" };
    expect(matches(altGraph, keyAction("back"))).toBe(false);
    expect(matches(key("/", controlShift), keyAction("shortcuts"))).toBe(true);
  });

  it("matches events to bindings, modifiers exactly", () => {
    expect(parseChord("Ctrl+Alt+Shift+O")).toEqual({ ctrl: true, shift: true, alt: true, meta: false, key: "O" });
    expect(matches(key("M", { ctrlKey: true, shiftKey: true }), keyAction("modelPicker"))).toBe(true);
    expect(matches(key("m", { ctrlKey: true }), keyAction("modelPicker"))).toBe(false);
    expect(matches(key("m", { altKey: true }), keyAction("recentModels"))).toBe(true);
    expect(matches(key("Enter"), keyAction("approve"))).toBe(true);
    expect(matches(key("Enter", { shiftKey: true }), keyAction("approve"))).toBe(false);
    expect(matches(key("Escape"), keyAction("decline"))).toBe(true);
    expect(matches(key("k", { ctrlKey: true }), keyAction("commandMenu"))).toBe(true);
    // Shifted punctuation: Ctrl+Shift+. arrives as ">", Ctrl+= is often typed as Ctrl++.
    expect(matchesChord(key(">", { ctrlKey: true, shiftKey: true }), "Ctrl+Shift+.")).toBe(true);
    expect(matchesChord(key("+", { ctrlKey: true, shiftKey: true }), "Ctrl+=")).toBe(true);
    expect(matchesChord(key("=", { ctrlKey: true }), "Ctrl+=")).toBe(true);
    expect(matchesChord(key("d", { metaKey: true, shiftKey: true }), "Super+Shift+D")).toBe(true);
    // `Ctrl++` is the plus key itself (the numeric keypad's), not Ctrl and an empty key.
    expect(parseChord("Ctrl++")).toEqual({ ctrl: true, shift: false, alt: false, meta: false, key: "+" });
    expect(matches(key("+", { ctrlKey: true }), keyAction("fontBigger"))).toBe(true);
    // Ctrl+Shift+[ is the previous thread, and only that: not also back (Ctrl+[).
    expect(matches(key("{", { ctrlKey: true, shiftKey: true }), keyAction("previousChat"))).toBe(true);
    expect(matches(key("}", { ctrlKey: true, shiftKey: true }), keyAction("nextChat"))).toBe(true);
    expect(matches(key("{", { ctrlKey: true, shiftKey: true }), keyAction("back"))).toBe(false);
    expect(matches(key("[", { ctrlKey: true }), keyAction("back"))).toBe(true);
    // A sequence (Escape Escape) is its owner's to match, never a single press.
    expect(matches(key("Escape"), keyAction("editPrevious"))).toBe(false);
  });
});

describe("on a Mac", () => {
  it("#5774 matches Mac ABC Option+digit for sidebar chat shortcuts", () => {
    setMacKeys(true);
    for (const [index, symbol] of [..."¡™£¢∞§¶•ª"].entries()) {
      const digit = index + 1;
      const event = { ...key(symbol, { altKey: true }), code: `Digit${digit}` };
      expect(matches(event, keyAction(`goToChat${digit}`)), `Option+${digit}`).toBe(true);
    }
  });

  it("#5774 reads the symbol as Option+digit for the sidebar chat shortcuts alone", () => {
    setMacKeys(true);
    const event = { ...key("£", { altKey: true }), code: "Digit3" };
    // These are matched in the window, the composer and the terminal, where the symbol may be typed text.
    const others = KEYMAP.filter((action) => !/^goToChat[1-9]$/.test(action.id)).map((action) => action.id);
    try {
      for (const id of others) {
        setOverrides({ goToChat3: [], [id]: ["Alt+3"] });
        expect(matches(event, keyAction(id)), id).toBe(false);
        expect(matches(key("3", { altKey: true }), keyAction(id)), id).toBe(true);
      }
      setOverrides({ goToChat3: [], goToChat1: ["Alt+3"] });
      expect(matches(event, keyAction("goToChat1"))).toBe(true);
    } finally {
      setOverrides({});
    }
  });

  const optionShortcuts = [
    ["recentModels", "µ", "KeyM", false],
    ["focusMainChat", "¬", "KeyL", false],
    ["viewAsk", "⁄", "Digit1", true],
    ["viewWork", "€", "Digit2", true],
  ] as const;

  it.each(optionShortcuts)("#7272 matches the Mac Option shortcut for %s", (id, symbol, code, shiftKey) => {
    setMacKeys(true);
    const action = keyAction(id);
    const event = { ...key(symbol, { altKey: true, shiftKey }), code };
    expect(action.keys.some((binding) => matchesChord(event, binding, action.context, true))).toBe(true);
  });

  it("#7272 gives a shifted symbol binding priority and requires the Mac physical key", () => {
    const event = { ...key("⁄", { altKey: true, shiftKey: true }), code: "Digit1" };
    const binding = keyAction("viewAsk").keys[0];
    const context = keyAction("viewAsk").context;
    expect(matchesChord(event, binding, context, true)).toBe(false);
    setMacKeys(true);
    expect(matchesChord({ ...event, key: "2" }, binding, context, true)).toBe(false);
    expect(matchesChord({ ...event, code: "Digit2" }, binding, context, true)).toBe(false);
    expect(matchesChord({ ...event, shiftKey: false }, binding, context, true)).toBe(false);
    setOverrides({ newChat: ["Shift+Alt+⁄"] });
    try {
      expect(matches(event, keyAction("newChat"))).toBe(true);
      expect(matchesChord(event, binding, context, true)).toBe(false);
    } finally {
      setOverrides({});
    }
  });

  it("keeps Option-digit fallback specific to Mac ABC and honors explicit symbol bindings", () => {
    const event = { ...key("¡", { altKey: true }), code: "Digit1" };
    const chat = keyAction("goToChat1");
    expect(matches(event, chat)).toBe(false);
    setMacKeys(true);
    expect(matches({ ...event, key: "2" }, chat)).toBe(false);
    expect(matches({ ...event, code: "Digit2" }, chat)).toBe(false);
    expect(matches({ ...event, shiftKey: true }, chat)).toBe(false);
    expect(matches({ ...event, metaKey: true }, chat)).toBe(false);
    expect(matches({ ...event, ctrlKey: true }, chat)).toBe(false);
    setOverrides({ newChat: ["Alt+¡"] });
    try {
      expect(matches(event, keyAction("newChat"))).toBe(true);
      expect(matches(event, chat)).toBe(false);
    } finally {
      setOverrides({});
    }
  });

  it("Ctrl is the Command key, Super the Control key; Tab and the terminal keep Control", () => {
    setMacKeys(true);
    // Cmd+P searches files and Cmd+T opens a preview; Control+P and Control+T do not.
    expect(matches(key("p", { metaKey: true }), keyAction("searchFiles"))).toBe(true);
    expect(matches(key("p", { ctrlKey: true }), keyAction("searchFiles"))).toBe(false);
    expect(matches(key("t", { metaKey: true }), keyAction("previewOpen"))).toBe(true);
    expect(matches(key("M", { metaKey: true, shiftKey: true }), keyAction("modelPicker"))).toBe(true);
    expect(matches(key(">", { metaKey: true, shiftKey: true }), keyAction("commentMode"))).toBe(true);
    // Super is the Control key there, so Super+Alt+P does not collide with Ctrl+Alt+P.
    expect(matches(key("p", { ctrlKey: true, altKey: true }), keyAction("togglePet"))).toBe(true);
    expect(matches(key("p", { metaKey: true, altKey: true }), keyAction("pinChat"))).toBe(true);
    // Control+Tab cycles threads on a Mac too, and Control+L clears the terminal.
    expect(matches(key("Tab", { ctrlKey: true }), keyAction("nextChat"))).toBe(true);
    expect(matches(key("Tab", { metaKey: true }), keyAction("nextChat"))).toBe(false);
    expect(matches(key("l", { ctrlKey: true }), keyAction("clearTerminal"))).toBe(true);
    expect(matches(key("l", { metaKey: true }), keyAction("goToLine"))).toBe(true);
    // A recorded binding is written as the table writes it, and labels name the Mac's keys.
    expect(chordOf(key("p", { metaKey: true, shiftKey: true }))).toBe("Ctrl+Shift+P");
    expect(chordOf(key("d", { ctrlKey: true, shiftKey: true }))).toBe("Shift+Super+D");
    expect(chordOf(key("Tab", { ctrlKey: true }))).toBe("Ctrl+Tab");
    expect(shortcutLabel("searchFiles")).toBe("Cmd+P");
    expect(shortcutLabel("togglePet")).toBe("Ctrl+Option+P");
    expect(keyLabel(keyAction("nextChat").keys[1])).toBe("Ctrl+Tab");
    expect(keyLabel(keyAction("previousChat").keys[2])).toBe("Ctrl+PageUp");
    expect(matches(key("PageDown", { ctrlKey: true }), keyAction("nextChat"))).toBe(true);
    expect(keyLabel("Ctrl+L", "terminal")).toBe("Ctrl+L");
    setMacKeys(false);
    expect(matches(key("p", { ctrlKey: true }), keyAction("searchFiles"))).toBe(true);
    expect(shortcutLabel("searchFiles")).toBe("Ctrl+P");
  });
});

describe("the Desktop guide (bug #6495)", () => {
  it("desktop docs use the New Window binding (bug #6495)", () => {
    const elsewhere = shortcutLabel("newWindow");
    setMacKeys(true);
    const onMac = shortcutLabel("newWindow");
    expect(guide).toContain(`File › New Window, ${elsewhere}; ${onMac} on a Mac`);
    expect(electronSpec).toContain(`File › New Window (${elsewhere}; ${onMac} on a Mac;`);
  });
});
