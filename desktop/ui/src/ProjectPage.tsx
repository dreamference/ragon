// A project's page in Ask (DESKTOP_PARITY_CLAUDE §4.7), shown while a new question would start in it:
// its standing instructions, its knowledge files and whether the agent can search them (`ragon-docs`,
// the collection knowledge.ts keeps), and its questions. Editing stays in the project dialog
// (ProjectDialog.tsx); adding files here goes through the same main-process call.

import { useEffect, useRef, useState } from "react";

import * as bridge from "./bridge";
import { humanBytes } from "./SettingsDialog";
import { Icon } from "./icons";
import { instructionsOf, knowledgeCollection, type KnowledgeFile } from "./projects";
import type { Project } from "./protocol/v2/Project";
import type { Thread } from "./protocol/v2/Thread";

/** How the agent reaches the knowledge: searched (indexed), being indexed, or read as files only. */
export function knowledgeReach(files: number, collection: Pick<bridge.DocsCollection, "counts"> | null): "none" | "searchable" | "indexing" | "files" {
  if (files === 0) return "none";
  if (!collection) return "files";
  return collection.counts.indexed > 0 && collection.counts.pending === 0 ? "searchable" : "indexing";
}

const REACH: Record<ReturnType<typeof knowledgeReach>, string> = {
  none: "",
  searchable: "The agent searches these files for the passages a question needs, and reads them whole when it must.",
  indexing: "Being indexed for search; until then the agent reads the files whole.",
  files: "The agent reads these files whole (search over them needs the local file index: Settings › Your documents).",
};

export function ProjectPage(props: {
  project: Project;
  questions: Thread[];
  title: (thread: Thread) => string;
  onOpen: (threadId: string) => void;
  onEdit: () => void;
  onLeave: () => void;
  notice: (error: unknown) => void;
  docsSearchAvailable: () => Promise<boolean>;
  /** Counts the changes made to knowledge files elsewhere (Edit project, over this page): each reads them again. */
  knowledgeChanges?: number;
}) {
  const [files, setFiles] = useState<KnowledgeFile[] | null>(null);
  const [canSearch, setCanSearch] = useState<boolean | null>(null);
  const [collection, setCollection] = useState<bridge.DocsCollection | null>(null);
  const id = props.project.id;
  const changes = props.knowledgeChanges ?? 0;
  const seen = useRef(changes);
  const readStatus = () => bridge.docs.status().then((status) => setCollection(status.collections.find((entry) => entry.name === knowledgeCollection(id)) ?? null)).catch(() => {});
  useEffect(() => {
    let current = true;
    if (!bridge.knowledge.available()) return setFiles([]);
    bridge.knowledge.list(id).then((found) => current && setFiles(found)).catch(() => current && setFiles((known) => known ?? []));
    void readStatus();
    // A change is indexed in the background, as added files are: its state is read again once that had time.
    const later = changes === seen.current ? null : setTimeout(() => void readStatus(), 1500);
    seen.current = changes;
    return () => {
      current = false;
      if (later) clearTimeout(later);
    };
  }, [id, changes]); // eslint-disable-line react-hooks/exhaustive-deps
  /** Files added: listed at once; the collection's state once the main process has had it indexed. */
  const addFiles = () => bridge.knowledge.add(id).then((found) => {
    setFiles(found);
    setTimeout(() => void readStatus(), 1500);
  }).catch(props.notice);
  const instructions = instructionsOf(props.project).trim();
  const reach = knowledgeReach(files?.length ?? 0, collection);
  const indexed = reach === "searchable";
  const { docsSearchAvailable } = props;
  useEffect(() => {
    setCanSearch(null);
    if (!indexed) return;
    let current = true;
    void docsSearchAvailable().then(
      (available) => { if (current) setCanSearch(available); },
      () => { if (current) setCanSearch(false); },
    );
    return () => { current = false; };
  }, [indexed, id, docsSearchAvailable]);
  const reachText = indexed
    ? canSearch === null ? "" : canSearch ? REACH.searchable : "Restart Ragon to search these files. Until then the agent reads them whole."
    : REACH[reach];
  // An index run takes as long as it takes: while one is on its way its state is read again, until it has ended or the page closes.
  useEffect(() => {
    if (reach !== "indexing") return;
    const again = setInterval(() => void readStatus(), 1500);
    return () => clearInterval(again);
  }, [reach, id]); // eslint-disable-line react-hooks/exhaustive-deps
  return (
    <div className="project-page" aria-label={`Project ${props.project.name}`}>
      <header>
        <Icon name="folderTree" size={20} />
        <h1>{props.project.name}</h1>
        <button className="link-button" onClick={props.onEdit}>Edit project…</button>
      </header>
      <p className="dialog-note starting-project">In the project <strong>{props.project.name}</strong>: new questions start with its instructions and its knowledge. <button className="link-button" onClick={props.onLeave}>Ask outside it</button></p>
      <section>
        <h2>Instructions</h2>
        {instructions ? <p className="project-instructions-text">{instructions}</p> : <p className="empty small">None yet: Edit project… gives the project standing instructions.</p>}
      </section>
      <section>
        <h2>Knowledge</h2>
        {files === null ? <p className="empty small">…</p> : files.length === 0 ? <p className="empty small">No files yet.</p> : (
          <ul className="project-files">
            {files.map((file) => <li key={file.name}><Icon name="file" size={14} /><span>{file.name}</span><span className="dialog-note">{file.size < 1024 ? `${file.size} B` : humanBytes(file.size)}</span></li>)}
          </ul>
        )}
        {reachText && <p className="dialog-note knowledge-reach">{reachText}</p>}
        {bridge.knowledge.available() ? (
          <button className="project-add-files" onClick={() => void addFiles()}><Icon name="plus" size={14} />Add files…</button>
        ) : null}
      </section>
      <section>
        <h2>Questions</h2>
        {props.questions.length === 0 ? <p className="empty small">None yet: write the first below.</p> : (
          <ul className="project-questions">
            {props.questions.map((thread) => (
              <li key={thread.id}><button className="link-button" onClick={() => props.onOpen(thread.id)}>{props.title(thread)}</button></li>
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}
