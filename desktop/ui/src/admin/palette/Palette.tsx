import { useEffect, useId, useRef, useState } from "react";
import type { Action } from "../transport";
import { closed, commandsFor, filterCommands, opensPalette, press, typed, type Command, type PaletteState } from "./commands";
import { palette } from "./strings";

/** The list, as a combobox with a listbox: the input keeps focus and names the active option. */
export function PaletteView({ commands, state, setState, choose }: {
  commands: Command[]; state: PaletteState; setState(next: PaletteState): void; choose(command: Command): void;
}) {
  const id = useId();
  const input = useRef<HTMLInputElement>(null);
  const shown = filterCommands(commands, state.query);
  const active = shown[state.index];
  useEffect(() => { if (state.open) input.current?.focus(); }, [state.open]);
  if (!state.open) return null;
  return <div role="dialog" aria-modal="true" aria-label={palette.title} className="admin-palette"
    onKeyDown={event => {
      if (event.key === "Enter" && active) { event.preventDefault(); choose(active); setState(closed); return; }
      const next = press(state, event.key, shown.length);
      if (next !== state) { event.preventDefault(); setState(next); }
    }}>
    <input ref={input} role="combobox" aria-expanded="true" aria-controls={`${id}-list`} aria-autocomplete="list"
      aria-label={palette.input} aria-activedescendant={active ? `${id}-${state.index}` : undefined}
      value={state.query} onChange={event => setState(typed(state, event.target.value))} />
    <p id={`${id}-hint`} className="admin-palette-hint">{palette.hint}</p>
    <ul id={`${id}-list`} role="listbox" aria-label={palette.list}>
      {shown.map((command, index) => <li key={command.id} id={`${id}-${index}`} role="option"
        aria-selected={index === state.index} onClick={() => { choose(command); setState(closed); }}>{command.label}</li>)}
    </ul>
    <p role="status" aria-live="polite" className="admin-palette-status">{shown.length ? palette.count(shown.length) : palette.none}</p>
  </div>;
}

/** Ctrl or Cmd with K toggles the palette anywhere in Admin; `choose` navigates to the command's area and action. */
export function CommandPalette({ catalogue, choose }: { catalogue: Action[]; choose(command: Command): void }) {
  const [state, setState] = useState<PaletteState>(closed);
  useEffect(() => {
    const listen = (event: KeyboardEvent) => {
      if (!opensPalette(event)) return;
      event.preventDefault();
      setState(current => (current.open ? closed : { ...closed, open: true }));
    };
    window.addEventListener("keydown", listen);
    return () => window.removeEventListener("keydown", listen);
  }, []);
  return <PaletteView commands={commandsFor(catalogue)} {...{ state, setState, choose }} />;
}
