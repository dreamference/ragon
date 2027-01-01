// Explore (specs/DREAMFERENCE_APP_UI_MATCH.md §12, #2087): three screens over what is on this machine. The home shows
// starter tasks bundled with the app beside the installed skills and the configured tools; an item's sheet shows its
// exact words or instructions and starts a chat with them, written in the composer and not sent; Installed shows what
// is here and leads to the files of the answers. Everything comes from the app and from the node (`skills/list`,
// `mcpServerStatus/list`, `fs/readFile`): the page asks nothing of the network, so it is the same at airgapped on.

import { useCallback, useEffect, useRef, useState } from "react";

import { skillSource, type ExtensionsTab } from "./ExtensionsView";
import { STARTERS, type Starter } from "./exploreStarters";
import { decodeFile } from "./files";
import { Icon, type IconName } from "./icons";
import { PageSide } from "./PageSide";
import type { SkillMetadata } from "./protocol/v2/SkillMetadata";
import type { RpcClient } from "./rpc";
import { friendlyName, oneLine, splitSkills } from "./skillcards";

interface Server {
  name: string;
  tools: Record<string, unknown>;
  toolsError: string | null;
}

type Item = { kind: "starter"; starter: Starter } | { kind: "skill"; skill: SkillMetadata } | { kind: "server"; server: Server };
type Kind = "all" | "ask" | "work" | "skills" | "tools";
/** A list of the node: null until it is read, "failed" when it could not be. */
type Listed<T> = T[] | "failed" | null;

const KINDS: readonly { id: Kind; label: string }[] = [
  { id: "all", label: "All" }, { id: "ask", label: "Ask" }, { id: "work", label: "Work" }, { id: "skills", label: "Skills" }, { id: "tools", label: "Tools" },
];

const rows = <T,>(list: Listed<T>): T[] => (Array.isArray(list) ? list : []);

/** What an item's card and sheet say of it. */
function shown(item: Item): { key: string; icon: IconName; title: string; text: string; kind: Kind } {
  if (item.kind === "starter") return { key: `starter:${item.starter.id}`, icon: item.starter.icon, title: item.starter.title, text: item.starter.description, kind: item.starter.where };
  if (item.kind === "skill") return { key: `skill:${item.skill.path}`, icon: "terminal", title: friendlyName(item.skill.name), text: oneLine(item.skill.description), kind: "skills" };
  const count = Object.keys(item.server.tools).length;
  return { key: `server:${item.server.name}`, icon: "plug", title: item.server.name, text: count === 1 ? "1 tool" : `${count} tools`, kind: "tools" };
}

/** One item: what it is, its exact words, what it needs, and Start chat. */
function ItemSheet(props: { item: Item; client: RpcClient; onStart: (where: "ask" | "work", text: string) => void; onClose: () => void }) {
  const { item, client } = props;
  const { title, text } = shown(item);
  const path = item.kind === "skill" ? item.skill.path : null;
  /** A skill's own file: null while it is read, "failed" when it could not be. */
  const [file, setFile] = useState<{ text: string } | "failed" | null>(null);
  useEffect(() => {
    if (path === null) return;
    let active = true;
    client.request("fs/readFile", { path })
      .then((answer) => {
        const read = decodeFile(answer.dataBase64).text;
        if (active) setFile(read === null ? "failed" : { text: read });
      })
      .catch(() => { if (active) setFile("failed"); });
    return () => { active = false; };
  }, [client, path]);
  const first = useRef<HTMLButtonElement>(null);
  const close = useRef(props.onClose);
  close.current = props.onClose;
  useEffect(() => {
    first.current?.focus();
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      close.current();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);

  const tools = item.kind === "server" ? Object.keys(item.server.tools).sort() : [];
  const start = item.kind === "starter" ? { where: item.starter.where, text: item.starter.prompt }
    : item.kind === "skill" ? { where: "work" as const, text: `$${item.skill.name} ` }
      : { where: "work" as const, text: `Use the ${item.server.name} tools to ` };
  const needs = item.kind === "starter" ? item.starter.needs
    : item.kind === "skill" ? [...(item.skill.dependencies?.tools ?? []).map((tool) => tool.value), "A project folder"].join(", ")
      : "A project folder";
  const blocked = item.kind === "skill" && !item.skill.enabled ? "This skill is turned off. Turn it on in Customize to use it."
    : item.kind === "server" && tools.length === 0 ? "This server offers no tools now. See Customize, MCP servers." : null;
  return (
    <div className="dialog-backdrop" onClick={props.onClose}>
      <section className="dialog explore-sheet" role="dialog" aria-modal="true" aria-label={title} onClick={(event) => event.stopPropagation()}>
        <h3>{title}</h3>
        <p>{item.kind === "skill" ? item.skill.description : text}</p>
        {item.kind === "starter" ? <pre>{item.starter.prompt}</pre> : null}
        {item.kind === "skill" ? (file === null ? <p className="dialog-note">Reading the instructions…</p> : file === "failed" ? <p className="dialog-note">Its instructions could not be read.</p> : <pre>{file.text}</pre>) : null}
        {item.kind === "server" && tools.length ? <pre>{tools.join("\n")}</pre> : null}
        {item.kind === "server" && item.server.toolsError ? <p className="dialog-note">{item.server.toolsError}</p> : null}
        <p className="dialog-note">{blocked ?? `Needs: ${needs}`}</p>
        <div className="dialog-actions">
          <button ref={blocked ? undefined : first} className="primary" disabled={blocked !== null} onClick={() => props.onStart(start.where, start.text)}>Start chat</button>
          <button ref={blocked ? first : undefined} onClick={props.onClose}>Close</button>
        </div>
      </section>
    </div>
  );
}

export function ExploreView(props: {
  /** The app's place for this page's own sidebar (PageSide.tsx). */
  sidebar: HTMLElement | null;
  client: RpcClient;
  cwd: string | null;
  thread: string | null;
  /** Starts a chat on that side with these words in the composer; nothing is sent. */
  onStart: (where: "ask" | "work", text: string) => void;
  /** Opens the files of the answers; absent where the app has none. */
  onFiles?: () => void;
  /** Opens Customize on that tab. */
  onCustomize: (tab: ExtensionsTab) => void;
  onClose: () => void;
}) {
  const { client, cwd, thread } = props;
  const [skills, setSkills] = useState<Listed<SkillMetadata>>(null);
  const [servers, setServers] = useState<Listed<Server>>(null);
  const [screen, setScreen] = useState<"home" | "installed">("home");
  const [kind, setKind] = useState<Kind>("all");
  const [search, setSearch] = useState("");
  const [open, setOpen] = useState<Item | null>(null);
  /** The other screen, from the start: words typed for one list do not hide the rows of the next. */
  const show = (next: "home" | "installed") => { setScreen(next); setSearch(""); };
  /** The newest reading: the answer of an older one is not shown. */
  const reading = useRef(0);
  const load = useCallback(() => {
    const now = ++reading.current;
    client.request("skills/list", cwd ? { cwds: [cwd] } : {})
      .then((answer) => { if (now === reading.current) setSkills((answer as { data?: { skills: SkillMetadata[] }[] }).data?.flatMap((entry) => entry.skills) ?? []); })
      .catch(() => { if (now === reading.current) setSkills("failed"); });
    client.request("mcpServerStatus/list", thread ? { threadId: thread } : {})
      .then((answer) => { if (now === reading.current) setServers((answer as { data?: Server[] }).data ?? []); })
      .catch(() => { if (now === reading.current) setServers("failed"); });
  }, [client, cwd, thread]);
  useEffect(() => {
    load();
    return () => { reading.current += 1; };
  }, [load]);

  const { installed, system } = splitSkills(rows(skills));
  const skillItems: Item[] = [...installed, ...system].map((skill) => ({ kind: "skill", skill }));
  const serverItems: Item[] = rows(servers).map((server) => ({ kind: "server", server }));
  const words = search.trim().toLowerCase();
  const found = (items: Item[]) => items.filter((item) => {
    const { title, text, kind: own } = shown(item);
    return (screen === "installed" || kind === "all" || kind === own) && `${title} ${text}`.toLowerCase().includes(words);
  });
  const sections = [
    ...(screen === "home" ? [{ title: "Starter tasks", items: found(STARTERS.map((starter) => ({ kind: "starter", starter }))) }] : []),
    { title: "Skills", items: found(skillItems) },
    { title: screen === "home" ? "Tools" : "MCP servers", items: found(serverItems) },
  ].filter(({ items }) => items.length);
  const failed = [skills === "failed" ? "skills" : null, servers === "failed" ? "tools" : null].filter((each) => each !== null);
  const waiting = skills === null || servers === null;
  const screens = [{ id: "home", label: "Explore" }, { id: "installed", label: "Installed" }] as const;
  return (
    <>
      <PageSide host={props.sidebar} title="Explore">
        {screens.map(({ id, label }) => <button key={id} className={`nav-row${screen === id ? " selected" : ""}`} aria-current={screen === id ? "page" : undefined} onClick={() => show(id)}><Icon name={id === "home" ? "search" : "check"} />{label}</button>)}
        <h3 className="section-label">Customize</h3>
        <button className="nav-row" onClick={() => props.onCustomize("plugins")}><Icon name="plug" />Plugins</button>
        <button className="nav-row" onClick={() => props.onCustomize("skills")}><Icon name="terminal" />Skills</button>
      </PageSide>
      <section className="page extensions-page" aria-label="Explore">
        <button className="icon page-close" aria-label="Close" onClick={props.onClose}><Icon name="x" size={16} /></button>
        <header className="page-title">
          <div><h2>{screen === "home" ? "Explore" : "Installed"}</h2><p>{screen === "home" ? "Start from a task, a skill or a tool on this machine." : "The skills and servers Ragon can use here."}</p></div>
          <div className="page-tools">
            <input type="search" aria-label="Search Explore" placeholder="Search" value={search} onChange={(event) => setSearch(event.target.value)} />
            {screen === "installed" && props.onFiles ? <button onClick={props.onFiles}>Files from answers</button> : null}
          </div>
        </header>
        <nav className="review-scopes" aria-label="Views">
          {screens.map(({ id, label }) => <button key={id} className={screen === id ? "selected" : ""} aria-pressed={screen === id} onClick={() => show(id)}>{label}</button>)}
        </nav>
        {screen === "home" ? (
          <nav className="review-scopes" aria-label="Kinds">
            {KINDS.map(({ id, label }) => <button key={id} className={kind === id ? "selected" : ""} aria-pressed={kind === id} onClick={() => setKind(id)}>{label}</button>)}
          </nav>
        ) : null}
        {failed.length ? <div className="page-banner" role="alert"><span>The {failed.join(" and ")} could not be read.</span><button onClick={load}>Retry</button></div> : null}
        {sections.map(({ title, items }) => (
          <section key={title} aria-label={title}>
            <h3 className="section-label">{title}</h3>
            <div className="card-grid">
              {items.map((item) => {
                const { key, icon, title: name, text } = shown(item);
                const off = item.kind === "skill" && !item.skill.enabled;
                return (
                  <button key={key} className={`card explore-card${off ? " off" : ""}`} title={item.kind === "skill" ? `${name} (${skillSource(item.skill)})` : name} onClick={() => setOpen(item)}>
                    <span className="card-badge"><Icon name={icon} size={16} /></span>
                    <span className="card-title">{name}</span>
                    <span className="card-text">{text}</span>
                  </button>
                );
              })}
            </div>
          </section>
        ))}
        {sections.length ? null : <p className="empty">{waiting ? "Reading what is installed…" : words || (screen === "home" && kind !== "all") ? "Nothing matches." : "Nothing is installed."}</p>}
      </section>
      {open ? <ItemSheet key={shown(open).key} item={open} client={client} onStart={props.onStart} onClose={() => setOpen(null)} /> : null}
    </>
  );
}
