// A file tab (DESKTOP_PARITY §2.8): a file read through the server's `fs/readFile`, highlighted,
// with line numbers, followed with `fs/watch` so the agent's edits show as they land. Opened from
// the file tree, the review pane or a message; `line` (1-based) is scrolled to and marked. Open
// in editor hands the file to the editor chosen in Settings.

import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";

import * as bridge from "./bridge";
import { LARGEST_SHOWN, decodeFile, highlighted, languageOf, lineCount, lineWithin, parentOf, relativeTo, sizeLabel } from "./files";
import { Icon } from "./icons";
import type { RpcClient } from "./rpc";
import type { Listen } from "./turns";

/** One line's height in the code view, in px; styles.css `.code-view` uses the same. */
export const LINE_HEIGHT = 20;

type Loaded =
  | { status: "loading" }
  | { status: "error"; message: string }
  | { status: "large"; bytes: number }
  | { status: "binary"; bytes: number }
  | { status: "text"; text: string; bytes: number; data: string; utf16?: true };

let nextWatch = 1;

export interface FileViewProps {
  path: string;
  /** The line to show and mark, 1-based; null for the top. */
  line: number | null;
  /** The thread's folder, so the path shows relative to it. */
  root: string | null;
  client: RpcClient;
  listen: Listen;
  editor: string | null;
  downloadHref?: string;
  onMention: (path: string) => void;
  notice: (error: unknown) => void;
}

export function FileView(props: FileViewProps) {
  const { path, client, listen, notice } = props;
  const [loaded, setLoaded] = useState<Loaded>({ status: "loading" });
  const [force, setForce] = useState(false);
  const [editable, setEditable] = useState(false);
  const [edit, setEdit] = useState<{ base: string; text: string; bom: boolean; crlf: boolean } | null>(null);
  const [saving, setSaving] = useState(false);
  const [conflict, setConflict] = useState<string | null>(null);
  const [marked, setMarked] = useState<number | null>(props.line);
  const body = useRef<HTMLDivElement>(null);

  const load = useCallback(async () => {
    try {
      const size = await bridge.fileSize(path).catch(() => null);
      if (size !== null && size > LARGEST_SHOWN && !force) return setLoaded({ status: "large", bytes: size });
      const answer = await client.request("fs/readFile", { path });
      const file = decodeFile(answer.dataBase64);
      setLoaded(file.text === null ? { status: "binary", bytes: file.bytes } : { status: "text", text: file.text, bytes: file.bytes, data: answer.dataBase64, utf16: file.utf16 });
    } catch (error) {
      setLoaded({ status: "error", message: error instanceof Error ? error.message : String(error) });
    }
  }, [path, client, force]);

  useEffect(() => {
    setLoaded({ status: "loading" });
    void load();
  }, [load]);

  const editableText = loaded.status === "text" && !loaded.utf16;
  useEffect(() => {
    let current = true;
    setEditable(false);
    if (editableText) {
      void bridge.fileEditable(path).then((allowed) => {
        if (current) setEditable(allowed);
      }).catch(() => {});
    }
    return () => { current = false; };
  }, [path, props.root, editableText]);

  const beginEdit = () => {
    if (loaded.status !== "text" || loaded.utf16) return;
    setEdit({
      base: loaded.data,
      text: loaded.text,
      bom: loaded.data.startsWith("77u/"),
      crlf: loaded.text.includes("\r\n") && !loaded.text.replaceAll("\r\n", "").includes("\n"),
    });
  };

  const save = async (expected: string) => {
    if (!edit || saving) return;
    setSaving(true);
    try {
      const text = (edit.bom ? "\ufeff" : "") + (edit.crlf ? edit.text.replace(/\r?\n/g, "\r\n") : edit.text);
      const result = await bridge.saveFileEdit(path, expected, text);
      if (result.saved) {
        setEdit(null);
        setConflict(null);
        void load();
      } else {
        setConflict(result.current);
      }
    } catch (error) {
      notice(error);
    } finally {
      setSaving(false);
    }
  };

  // Follow the file: a change the agent (or anyone) makes reads it again.
  useEffect(() => {
    const watchId = `file${nextWatch++}`;
    client.request("fs/watch", { watchId, path }).catch(() => {});
    let timer: ReturnType<typeof setTimeout> | null = null;
    const stop = listen((notification) => {
      if (notification.method !== "fs/changed" || notification.params.watchId !== watchId) return;
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => void load(), 150);
    });
    return () => {
      stop();
      if (timer) clearTimeout(timer);
      client.request("fs/unwatch", { watchId }).catch(() => {});
    };
  }, [path, client, listen, load]);

  // A line past the end (go to line 500 in a short file) marks the last one.
  const lines = loaded.status === "text" ? lineCount(loaded.text) : 0;
  useEffect(() => setMarked(props.line && lines ? lineWithin(String(props.line), lines) : props.line), [props.line, lines]);

  // Bring the asked-for line into view, a third of the way down.
  useLayoutEffect(() => {
    const element = body.current;
    if (!element || loaded.status !== "text" || !props.line) return;
    const line = lineWithin(String(props.line), lines) ?? props.line;
    element.scrollTop = Math.max(0, (line - 1) * LINE_HEIGHT - element.clientHeight / 3);
  }, [props.line, loaded.status, lines]);

  const language = languageOf(path);
  const html = useMemo(() => (loaded.status === "text" ? highlighted(loaded.text, language) : ""), [loaded, language]);
  const numbers = useMemo(() => Array.from({ length: lines }, (_, index) => index + 1), [lines]);
  const shown = relativeTo(props.root, path);

  const openEditor = () => {
    bridge.openInEditor(props.root ?? parentOf(path), relativeTo(props.root ?? parentOf(path), path), marked, props.editor).catch(notice);
  };

  return (
    <div className="file-view">
      <div className="file-tools">
        <span className="file-path" title={path}>{shown}</span>
        {loaded.status === "text" ? <span className="file-meta">{lines.toLocaleString()} lines · {sizeLabel(loaded.bytes)}{language ? ` · ${language}` : ""}</span> : null}
        <span className="spacer" />
        {props.downloadHref ? <a className="link-button" href={props.downloadHref} download>Download</a> : null}
        <button className="link-button" title="Name this file in the composer" onClick={() => props.onMention(marked ? `${path}:${marked}` : path)}>Mention</button>
        {bridge.git.available() ? <button className="link-button" title="Open in the editor chosen in Settings" onClick={openEditor}>Open in editor</button> : null}
        {edit ? (
          <>
            <button className="link-button" disabled={saving || conflict !== null} onClick={() => void save(edit.base)}>Save</button>
            <button className="link-button" disabled={saving} onClick={() => { setEdit(null); setConflict(null); }}>Cancel edit</button>
          </>
        ) : editable && editableText ? (
          <button className="link-button" onClick={beginEdit}>Edit</button>
        ) : null}
        <button className="icon" title="Read the file again" aria-label="Reload the file" disabled={edit !== null} onClick={() => void load()}><Icon name="undo" size={14} /></button>
      </div>
      {edit && conflict !== null ? (
        <div className="notice" role="group" aria-label="File changed on disk">
          The file changed on disk. Overwrite the version found when you tried to save?
          {" "}<button className="link-button" disabled={saving} onClick={() => void save(conflict)}>Overwrite</button>
          {" "}<button className="link-button" disabled={saving} onClick={() => setConflict(null)}>Keep editing</button>
        </div>
      ) : null}
      {edit ? (
        <textarea className="file-edit" aria-label="File contents" spellCheck={false} value={edit.text} disabled={saving}
          onChange={(event) => setEdit({ ...edit, text: event.target.value })}
          onKeyDown={(event) => {
            if (!(event.metaKey || event.ctrlKey) || event.key.toLowerCase() !== "s") return;
            event.preventDefault();
            if (conflict === null) void save(edit.base);
          }} />
      ) : <>
        {loaded.status === "loading" ? <p className="empty small">Reading…</p> : null}
        {loaded.status === "error" ? <div className="notice">{loaded.message}</div> : null}
        {loaded.status === "binary" ? <p className="empty small">A binary file ({sizeLabel(loaded.bytes)}): nothing to show as text.</p> : null}
        {loaded.status === "large" ? (
          <p className="empty small">
            This file is {sizeLabel(loaded.bytes)}, too large to show here without slowing the window.{" "}
            <button className="link-button" onClick={() => setForce(true)}>Show it anyway</button>
          </p>
        ) : null}
        {loaded.status === "text" ? (
          <div className="code-view" ref={body} role="region" aria-label={`${shown}, ${lines} lines`}>
            <div className="code-gutter" aria-hidden="true">
              {numbers.map((number) => (
                <span key={number} className={number === marked ? "marked" : ""} onClick={() => setMarked(number === marked ? null : number)}>{number}</span>
              ))}
            </div>
            <div className="code-text">
              {marked ? <div className="line-mark" style={{ top: (marked - 1) * LINE_HEIGHT }} /> : null}
              <pre className="hljs"><code dangerouslySetInnerHTML={{ __html: html }} /></pre>
            </div>
          </div>
        ) : null}
      </>}
    </div>
  );
}
