import { isImeKey } from "../../ime";
import { useCallback, useEffect, useId, useRef, useState } from "react";
import { Dialog } from "../ActionForm";
import type { Area } from "../english";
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
  return <Dialog title={palette.title} close={() => setState(closed)} className="admin-palette"
    onKeyDown={event => {
      if (isImeKey(event.nativeEvent)) return;
      if (event.key === "Enter" && active) { event.preventDefault(); setState(closed); choose(active); return; }
      const next = press(state, event.key, shown.length);
      if (next !== state) { event.preventDefault(); setState(next); }
    }}>
    <input ref={input} data-admin-control="palette-query" role="combobox" aria-expanded="true" aria-controls={`${id}-list`} aria-autocomplete="list"
      aria-label={palette.input} aria-activedescendant={active ? `${id}-${state.index}` : undefined}
      value={state.query} onChange={event => setState(typed(state, event.target.value))} />
    <p id={`${id}-hint`} className="admin-palette-hint">{palette.hint}</p>
    <ul id={`${id}-list`} role="listbox" aria-label={palette.list}>
      {shown.map((command, index) => <li key={command.id} id={`${id}-${index}`} role="option"
        aria-selected={index === state.index} data-admin-control={`palette-${command.id}`} onClick={() => { setState(closed); choose(command); }}>{command.label}</li>)}
    </ul>
    <p role="status" aria-live="polite" className="admin-palette-status">{shown.length ? palette.count(shown.length) : palette.none}</p>
    <button type="button" data-admin-control="palette-close" onClick={() => setState(closed)}>{palette.close}</button>
  </Dialog>;
}

/** Ctrl or Cmd with K toggles the palette anywhere in Admin; `choose` navigates to the command's area and action. */
export function CommandPalette({ catalogue, visibleAreas, choose }: {
  catalogue: Action[]; visibleAreas: readonly Area[]; choose(command: Command): void;
}) {
  const [state, setState] = useState<PaletteState>(closed);
  const opener = useRef<HTMLElement | null>(null);
  const open = useCallback((from: Element | null) => {
    opener.current = from instanceof HTMLElement ? from : null;
    setState({ ...closed, open: true });
  }, []);
  useEffect(() => {
    if (state.open) return;
    if (opener.current?.isConnected) opener.current.focus({ preventScroll: true });
    opener.current = null;
  }, [state.open]);
  useEffect(() => {
    const listen = (event: KeyboardEvent) => {
      if (!opensPalette(event) || event.defaultPrevented || event.repeat) return;
      const modal = document.querySelector("dialog[open]");
      if (modal && !modal.classList.contains("admin-palette")) return;
      event.preventDefault();
      if (state.open) setState(closed);
      else open(document.activeElement);
    };
    const closeOnBack = () => setState(closed);
    window.addEventListener("keydown", listen);
    window.addEventListener("popstate", closeOnBack);
    return () => {
      window.removeEventListener("keydown", listen);
      window.removeEventListener("popstate", closeOnBack);
    };
  }, [open, state.open]);

  return <>
    <button type="button" aria-haspopup="dialog" aria-keyshortcuts="Control+k Meta+k"
      data-admin-control="palette-open" onClick={event => open(event.currentTarget)}>{palette.search}</button>
    <PaletteView commands={commandsFor(catalogue).filter(command => visibleAreas.includes(command.area))}
      state={state} setState={setState} choose={command => {
        if (command.action) opener.current = null;
        choose(command);
      }} />
  </>;
}
