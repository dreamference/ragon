// New project and Edit project (owner rulings 2026-12-20, scratch picture "owner-target"): a project is
// made from its NAME alone. Ragon gives it a folder of its own on the machine the agent runs on (the
// node that serves the page in a browser, this computer in the desktop app), and the user never types
// or sees a path. "What do you want to work on?" is the project's standing instructions (editable in
// full later); the Context box takes files and folders, by drop or with +, and copies them into the
// project's folder with their layout kept. A second project of the same name is refused, by a rename too.
// Edit project also lists the project's knowledge files (added on its page, ProjectPage.tsx), each with
// Remove; a project's folders are Ragon's and never edited here.
// Saved through `project/create` (its one root is the folder Ragon made) or `project/update`.

import { isImeKey } from "./ime";
import { useContext, useEffect, useRef, useState, type DragEvent } from "react";

import { OTHER_ACCOUNT } from "./account";
import * as bridge from "./bridge";
import { Icon } from "./icons";
import { FILE_LIMIT_MB, MAX_FILES, dropEntries, itemsFromEntries, itemsFromFiles, type ContextItem } from "./projectDrop";
import { adminLocale } from "./i18n";
import { DesktopLanguage } from "./i18n/desktop";
import { projectTextFor } from "./projectText";
import { INSTRUCTIONS_KEY, instructionsOf, primaryFolder, withMetadata, type KnowledgeFile } from "./projects";
import type { Project } from "./protocol/v2/Project";
import { RpcError, type RpcClient } from "./rpc";

const LIMIT_BYTES = FILE_LIMIT_MB * 1024 * 1024;

/** The projects being given a folder now, by id: a second request for one waits for the first. */
const giving = new Map<string, Promise<string>>();

/**
 * Gives a project that has no folder one Ragon makes for it, as a new project gets, and answers its path.
 * One request at a time for a project; one that has a folder by now keeps it, and that one is answered.
 * `mayGo` is asked before each write, after whatever was waited for; when it throws, nothing more is written (#4288).
 */
export function giveFolder(client: RpcClient, project: Project, mayGo: () => Promise<void> = async () => {}): Promise<string> {
  const running = giving.get(project.id);
  if (running) return running;
  const given = makeAndAssign(client, project, mayGo).finally(() => giving.delete(project.id));
  giving.set(project.id, given);
  return given;
}

/** The project's first folder as the server has it now, not as the page last saw it. */
const folderNow = async (client: RpcClient, projectId: string) =>
  primaryFolder(((await client.request("project/read", { projectId })) as { project: Project }).project);

async function makeAndAssign(client: RpcClient, project: Project, mayGo: () => Promise<void>): Promise<string> {
  const assigned = await folderNow(client, project.id);
  if (assigned) return assigned;
  let folder = "";
  // The name's folder may be there already (an older project of the same name): then the next number is tried.
  for (let count = 1; !folder; count++) {
    await mayGo();
    try {
      folder = await bridge.projectFolders.create(count === 1 ? project.name : `${project.name} ${count}`);
    } catch (refused) {
      if (!(refused instanceof bridge.ProjectFolderError) || refused.code !== "taken" || count >= 20) throw refused;
    }
  }
  try {
    await mayGo();
  } catch (refused) {
    // The folder is still empty: take it back, so the name is free again.
    await bridge.projectFolders.remove(folder).catch(() => undefined);
    throw refused;
  }
  try {
    // Only the folder: metadata sent along would replace what was edited since the page read it.
    await client.request("project/update", { projectId: project.id, roots: [{ path: folder }] });
  } catch (failure) {
    // The change may be made though its answer was lost. The folder is taken back only when the server
    // refused and the project does not have it; an empty folder left over harms nothing.
    const now = await folderNow(client, project.id).catch(() => undefined);
    if (now === folder) return folder;
    if (failure instanceof RpcError && now !== undefined) await bridge.projectFolders.remove(folder).catch(() => undefined);
    throw failure;
  }
  return folder;
}

export function ProjectDialog(props: {
  client: RpcClient;
  /** The project edited, or null for a new one. */
  project: Project | null;
  /** The names of the projects the account has: a new or renamed one may not take another's. */
  names?: string[];
  /** Create was pressed: from here on the new project is on its way. What it answers is called with the project, instead of `onSaved`: it is this creation's alone. */
  onCreate?: () => (project: Project) => void;
  onSaved: (project: Project) => void;
  onClose: () => void;
  /** A knowledge file was removed: that is done at once, not with Save, so the page behind the dialog reads its files again. */
  onKnowledgeChange?: () => void;
  notice: (error: unknown) => void;
  /** Whose window it is (account.ts `windowOwner`), null when that cannot be told: read afresh, and as last read. */
  account: { read: () => Promise<string | null>; last: () => string | null };
}) {
  const { client, project, notice } = props;
  const t = projectTextFor(useContext(DesktopLanguage) ?? adminLocale());
  const [name, setName] = useState(project?.name ?? "");
  const [instructions, setInstructions] = useState(project ? instructionsOf(project) : "");
  const [items, setItems] = useState<ContextItem[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [saving, setSaving] = useState(false);
  const [submitted, setSubmitted] = useState(false);
  const pendingCreation = useRef<AbortController | null>(null);
  // Only Cancel stops a creation. Leaving the dialog any other way only closes it: the project is still made (#3874).
  const cancel = () => {
    pendingCreation.current?.abort();
    props.onClose();
  };
  // A project made before the dialog had a folder of its own takes no files here (nothing is copied into a folder the user chose).
  const [ownFolder, setOwnFolder] = useState<string | null>(null);
  const [knowledge, setKnowledge] = useState<KnowledgeFile[]>([]);
  const chooser = useRef<HTMLInputElement>(null);
  /** Whose words this dialog holds: the account it was opened for (#4288). */
  const { account } = props;
  const [writer, setWriter] = useState(() => account.last());
  useEffect(() => {
    // Opened while it could not be told: asked at once, before anything is written.
    if (writer === null) void account.read().then(setWriter);
  }, []);
  /** Asked before each request that carries them; when it cannot be told whose window it is, nothing goes out. */
  const stillTheirs = async () => {
    if (writer === null || (await account.read()) !== writer) throw new Error(OTHER_ACCOUNT);
  };

  const projectId = project?.id ?? null;
  const removeFile = (id: string, file: string) => stillTheirs().then(() => bridge.knowledge.remove(id, file)).then((left) => {
    setKnowledge(left);
    props.onKnowledgeChange?.();
  }).catch(notice);
  useEffect(() => {
    if (!projectId || !bridge.knowledge.available()) return;
    let live = true;
    bridge.knowledge.list(projectId).then((found) => live && setKnowledge(found)).catch(() => undefined);
    return () => {
      live = false;
    };
  }, [projectId]);

  useEffect(() => {
    const folder = project ? primaryFolder(project) : null;
    if (!folder) return;
    let live = true;
    bridge.projectFolders.own(folder).then((own) => live && setOwnFolder(own ? folder : null)).catch(() => undefined);
    return () => {
      live = false;
    };
  }, [project]);

  const counted = (list: ContextItem[]) => list.reduce((sum, item) => sum + item.files.length, 0);

  /** Adds rows, leaving out files over the limit (said once) and rows already there. */
  const add = (incoming: ContextItem[], truncated = false) => {
    const big = incoming.flatMap((item) => item.files).find((entry) => entry.file.size > LIMIT_BYTES);
    const kept = incoming
      .map((item) => ({ ...item, files: item.files.filter((entry) => entry.file.size <= LIMIT_BYTES) }))
      .filter((item) => item.files.length > 0);
    setItems((current) => [...current, ...kept.filter((item) => !current.some((each) => each.key === item.key))]);
    setError(big ? t.tooLarge(big.file.name, FILE_LIMIT_MB) : truncated ? t.tooMany(MAX_FILES) : null);
  };

  const onDrop = (event: DragEvent) => {
    event.preventDefault();
    setDragging(false);
    const entries = dropEntries(event.dataTransfer);
    if (!entries) return add(itemsFromFiles(Array.from(event.dataTransfer.files)));
    void itemsFromEntries(entries, counted(items)).then(({ items: dropped, truncated }) => add(dropped, truncated)).catch(notice);
  };

  /** Copies the rows into the project's folder; answers how many files were not written. */
  const copyIn = async (folder: string): Promise<number> => {
    let failed = 0;
    let theirs = true;
    /** Asked afresh for every file: what the window last read can be older than a sign-in elsewhere. Once it is another's, no more go. */
    const mayGo = async () => {
      theirs = theirs && (await stillTheirs().then(() => true, () => false));
      if (!theirs) throw new Error(OTHER_ACCOUNT);
    };
    for (const entry of items.flatMap((item) => item.files)) {
      try {
        await mayGo();
        // And again by the bridge, once the file is read (#4288).
        await bridge.projectFolders.write(folder, entry.path, entry.file, mayGo);
      } catch {
        failed++;
      }
    }
    return failed;
  };

  const save = async () => {
    const wanted = name.trim();
    if (!wanted) return setError(t.needsName);
    // A project may keep its own name, in any case, whatever other projects are called.
    const kept = project?.name.trim().toLowerCase() === wanted.toLowerCase();
    if (!kept && (props.names ?? []).some((each) => each.trim().toLowerCase() === wanted.toLowerCase())) return setError(t.taken(wanted));
    setSaving(true);
    setError(null);
    const creation = project ? null : new AbortController();
    pendingCreation.current = creation;
    const made = (project ? undefined : props.onCreate?.()) ?? props.onSaved;
    try {
      if (project) {
        await stillTheirs();
        const answer = await client.request("project/update", { projectId: project.id, name: wanted, metadata: withMetadata(project.metadata, { [INSTRUCTIONS_KEY]: instructions.trim() }) });
        const failed = ownFolder && items.length ? await copyIn(ownFolder) : 0;
        if (failed) notice(t.notAdded(failed));
        props.onSaved((answer as { project: Project }).project);
        return;
      }
      let folder: string;
      await stillTheirs();
      if (creation?.signal.aborted) return;
      try {
        folder = await bridge.projectFolders.create(wanted);
      } catch (refused) {
        if (refused instanceof bridge.ProjectFolderError) return setError(refused.message);
        throw refused;
      }
      let created: Project;
      let asked = false;
      try {
        await stillTheirs();
        if (creation?.signal.aborted) {
          await bridge.projectFolders.remove(folder).catch(() => undefined);
          return;
        }
        // Once sent, the server may commit even if this window closes or loses the answer.
        pendingCreation.current = null;
        setSubmitted(true);
        asked = true;
        const answer = await client.request("project/create", {
          name: wanted, roots: [{ path: folder }], metadata: withMetadata({}, { [INSTRUCTIONS_KEY]: instructions.trim() }),
          idempotencyKey: `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`,
        });
        created = (answer as { project: Project }).project;
      } catch (failure) {
        // A lost answer may have left a project pointing here. Only a refusal, or a request never sent, releases its folder.
        if (!asked || failure instanceof RpcError) await bridge.projectFolders.remove(folder).catch(() => undefined);
        throw failure;
      }
      const failed = items.length ? await copyIn(folder) : 0;
      if (failed) notice(t.notAdded(failed));
      made(created);
    } catch (failure) {
      if (!creation?.signal.aborted) notice(failure);
    } finally {
      pendingCreation.current = null;
      setSubmitted(false);
      setSaving(false);
    }
  };

  const takesFiles = !project || ownFolder !== null;
  const title = project ? t.editTitle : t.newTitle;
  return (
    <div className="dialog-backdrop" onClick={props.onClose}>
      <section className="dialog project-dialog" role="dialog" aria-label={title} onClick={(event) => event.stopPropagation()}
        onKeyDown={(event) => !isImeKey(event.nativeEvent) && event.key === "Escape" && props.onClose()}>
        <header><h2>{title}</h2><button className="icon" aria-label={t.close} title={t.close} onClick={props.onClose}><Icon name="x" size={16} /></button></header>
        <label className="field">
          <span>{t.name}</span>
          <input value={name} autoFocus placeholder={t.namePlaceholder} aria-label={t.name} aria-invalid={error === t.needsName || undefined}
            onChange={(event) => setName(event.target.value)} onKeyDown={(event) => !isImeKey(event.nativeEvent) && event.key === "Enter" && !saving && void save()} />
        </label>
        <label className="field">
          <span>{project ? t.instructions : <>{t.goal} <span className="optional">{t.optional}</span></>}</span>
          <textarea className="project-instructions" value={instructions} rows={project ? 6 : 3} aria-label={project ? t.instructions : t.goal}
            placeholder={project ? undefined : t.goalPlaceholder} onChange={(event) => setInstructions(event.target.value)} />
        </label>
        {takesFiles ? (
          <div className={`project-context${dragging ? " dragging" : ""}`} role="group" aria-label={t.context}
            onDragOver={(event) => {
              event.preventDefault();
              setDragging(true);
            }}
            onDragLeave={() => setDragging(false)} onDrop={onDrop}>
            <div className="project-context-head">
              <span>{t.context} <span className="optional">{t.optional}</span></span>
              <button className="icon" aria-label={t.addFiles} title={t.addFiles} onClick={() => chooser.current?.click()}><Icon name="plus" size={16} /></button>
            </div>
            <input ref={chooser} type="file" multiple hidden aria-hidden="true" tabIndex={-1}
              onChange={(event) => {
                add(itemsFromFiles(Array.from(event.target.files ?? [])));
                event.target.value = "";
              }} />
            {items.length ? (
              <ul className="project-context-items">
                {items.map((item) => (
                  <li key={item.key}>
                    <Icon name={item.folder ? "folder" : "file"} size={14} />
                    <span className="project-context-name" title={item.name}>{item.name}</span>
                    {item.folder ? <span className="planned-note">{t.files(item.files.length)}</span> : null}
                    <button className="icon" aria-label={t.remove(item.name)} title={t.remove(item.name)}
                      onClick={() => setItems(items.filter((each) => each.key !== item.key))}><Icon name="x" size={12} /></button>
                  </li>
                ))}
              </ul>
            ) : null}
            <button className="project-drop" onClick={() => chooser.current?.click()}>{t.drop}</button>
          </div>
        ) : null}
        {project && knowledge.length ? (
          <div role="group" aria-label={t.knowledge}>
            <div className="project-context-head"><span>{t.knowledge}</span></div>
            <ul className="project-context-items">
              {knowledge.map((file) => (
                <li key={file.name}>
                  <Icon name="file" size={14} />
                  <span className="project-context-name" title={file.name}>{file.name}</span>
                  <button className="icon" aria-label={t.remove(file.name)} title={t.remove(file.name)}
                    onClick={() => void removeFile(project.id, file.name)}><Icon name="x" size={12} /></button>
                </li>
              ))}
            </ul>
          </div>
        ) : null}
        {error ? <p className="dialog-note warning" role="alert">{error}</p> : null}
        <div className="buttons project-buttons">
          <button onClick={submitted ? props.onClose : cancel}>{submitted ? t.close : t.cancel}</button>
          <button className="primary" disabled={saving} onClick={() => void save()}>{project ? t.save : t.create}</button>
        </div>
      </section>
    </div>
  );
}
