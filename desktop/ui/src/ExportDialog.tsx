// Export a thread (the owner's decision 6, exportthread.ts): the options, the exact text that will be
// saved, and Save, which writes a file on this machine (the desktop app's save dialog; a download in a
// browser). Nothing is uploaded anywhere.

import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";

import * as bridge from "./bridge";
import { answerPictures, DEFAULT_EXPORT, exportName, threadHtml, threadMarkdown, type ExportOptions, type ExportSource } from "./exportthread";
import { Icon } from "./icons";
import type { Thread } from "./protocol/v2/Thread";
import type { Turn } from "./protocol/v2/Turn";
import type { RpcClient } from "./rpc";

/** Every turn of a thread, oldest first, with full items. */
async function allTurns(client: RpcClient, threadId: string): Promise<Turn[]> {
  const turns: Turn[] = [];
  let cursor: string | null = null;
  const seen = new Set<string>();
  do {
    const answer = (await client.request("thread/turns/list", { threadId, limit: 100, sortDirection: "asc", itemsView: "full", ...(cursor ? { cursor } : {}) })) as { data?: Turn[]; nextCursor?: string | null };
    turns.push(...(answer.data ?? []));
    cursor = answer.nextCursor ?? null;
    // A cursor that comes again would be read for ever, and stopping there would save part of the chat.
    if (cursor && seen.has(cursor)) throw new Error("the server sent the same page twice");
    if (cursor) seen.add(cursor);
  } while (cursor);
  return turns;
}

/** The pictures as `data:` addresses; one that cannot be read is left out. */
async function readPictures(addresses: string[]): Promise<Map<string, string>> {
  const read = new Map<string, string>();
  for (const address of addresses) {
    try {
      const answer = await fetch(address);
      if (!answer.ok) continue;
      const bytes = new Uint8Array(await answer.arrayBuffer());
      let binary = "";
      for (let at = 0; at < bytes.length; at += 0x8000) binary += String.fromCharCode(...bytes.subarray(at, at + 0x8000));
      read.set(address, `data:image/jpeg;base64,${btoa(binary)}`);
    } catch {
      // The page says that this picture is not included.
    }
  }
  return read;
}

export function ExportDialog(props: { client: RpcClient; thread: Thread; title: string; home: string | null; opener?: HTMLElement | null; onClose: () => void; notice: (error: unknown) => void }) {
  const { client, thread, notice } = props;
  const [options, setOptions] = useState<ExportOptions>(DEFAULT_EXPORT);
  const [turns, setTurns] = useState<Turn[] | null>(null);
  const [saved, setSaved] = useState<string | null>(null);
  const first = useRef<HTMLButtonElement>(null);
  const opener = props.opener;
  useEffect(() => {
    const previous = opener ?? document.activeElement;
    first.current?.focus();
    return () => { if (previous instanceof HTMLElement && previous.isConnected) previous.focus(); };
  }, [opener]);

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      props.onClose();
    } else if (event.key === "Tab") {
      const controls = [...event.currentTarget.querySelectorAll<HTMLButtonElement | HTMLInputElement | HTMLSelectElement>("button, input, select")].filter((control) => !control.disabled);
      const start = controls[0];
      const end = controls[controls.length - 1];
      if (event.shiftKey ? document.activeElement === start : document.activeElement === end) {
        event.preventDefault();
        (event.shiftKey ? end : start)?.focus();
      }
    }
  };
  /** Why the chat could not be read; nothing is saved until it has been. */
  const [failed, setFailed] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    allTurns(client, thread.id)
      .then((read) => { setFailed(null); setTurns(read); })
      .catch((error) => { setTurns(null); setFailed(error instanceof Error ? error.message : String(error)); notice(error); });
  }, [client, thread.id, notice, attempt]);

  const retry = () => {
    first.current?.focus(); // "Try again" goes away now, and the focus must stay in the dialog
    setFailed(null);
    setAttempt((count) => count + 1);
  };

  /** The answers' pictures, once read; the page is not saved before. */
  const [pictures, setPictures] = useState<Map<string, string> | null>(null);
  useEffect(() => {
    if (!turns) return;
    let current = true;
    setPictures(null);
    void readPictures(answerPictures({ title: "", cwd: "", home: null, turns })).then((read) => { if (current) setPictures(read); });
    return () => { current = false; };
  }, [turns]);
  const reading = turns === null || (options.format === "html" && pictures === null);

  const source: ExportSource | null = turns ? { title: props.title, cwd: thread.cwd, home: props.home, turns } : null;
  const text = useMemo(() => (source ? (options.format === "html" ? threadHtml(source, options, pictures ?? undefined) : threadMarkdown(source, options)) : ""), [source, options, pictures]);
  const set = (change: Partial<ExportOptions>) => {
    setSaved(null);
    setOptions((current) => ({ ...current, ...change }));
  };

  const save = async () => {
    const name = exportName(props.title, options.format);
    try {
      if (bridge.host() === "electron") {
        const path = await bridge.saveText(name, text);
        if (path) setSaved(path);
      } else {
        const link = document.createElement("a");
        link.href = URL.createObjectURL(new Blob([text], { type: options.format === "html" ? "text/html" : "text/markdown" }));
        link.download = name;
        link.click();
        URL.revokeObjectURL(link.href);
        setSaved(name);
      }
    } catch (error) {
      notice(error);
    }
  };

  const check = (key: keyof ExportOptions, label: string) => (
    <label><input type="checkbox" checked={Boolean(options[key])} onChange={(event) => set({ [key]: event.target.checked } as Partial<ExportOptions>)} /> {label}</label>
  );

  return (
    <div className="dialog-backdrop" onClick={props.onClose}>
      <section className="dialog export-dialog" role="dialog" aria-modal="true" aria-label="Export the chat" onKeyDown={onKeyDown} onClick={(event) => event.stopPropagation()}>
        <header><h2>Export the chat</h2><button ref={first} className="icon" aria-label="Close" onClick={props.onClose}><Icon name="x" size={16} /></button></header>
        <p className="dialog-note">A file on this computer, nothing uploaded. Read it below before saving: what is redacted is redacted in the text you see.</p>
        <div className="export-options">
          <label className="field">Format
            <select value={options.format} aria-label="Format" onChange={(event) => set({ format: event.target.value as ExportOptions["format"] })}>
              <option value="markdown">Markdown (.md)</option>
              <option value="html">A web page (.html)</option>
            </select>
          </label>
          {check("redactPaths", "Hide folder paths")}
          {check("redactEmails", "Hide e-mail addresses")}
          {check("redactTokens", "Hide tokens, keys and passwords")}
          {check("includeCommands", "Include the commands and their output")}
          {check("includeReasoning", "Include the agent's thinking")}
        </div>
        {failed === null ? <pre className="export-preview" aria-label="What will be saved">{reading ? "Reading the chat…" : text.replace(/(data:image\/jpeg;base64,)[A-Za-z0-9+/=]+/g, "$1…")}</pre> : (
          <p className="dialog-note warning" role="alert">
            The chat could not be read: {failed} <button onClick={retry}>Try again</button>
          </p>
        )}
        <div className="buttons">
          <button className="primary" disabled={reading} onClick={() => void save()}>Save…</button>
          <button onClick={props.onClose}>Close</button>
          {saved ? <span className="planned-note" role="status">Saved {saved}</span> : null}
        </div>
      </section>
    </div>
  );
}
