// The installer's question at the app's first start, on a Mac or Windows node whose installer had
// nobody to ask (FRONTDOOR R2, OP25): "First machine" or "Add to my cluster". The second lists the
// primaries on the network, which is the first time the app browses, and says what to run on the
// chosen one: the node's own request needs a terminal (`ragon node request`).
import { useRef, useState } from "react";

import type { InstallKind, InstallQuestion, NodeEntry, NodeList } from "./bridge";
import { RagonMark } from "./icons";
import { INSTALL_WORDS as WORDS } from "./installWords";

/** The primaries to offer, by the rule of `ragon node request`: they can take a node in, and are not this machine. */
export const primariesOf = (list: NodeList, self: string | null): NodeEntry[] =>
  list.nodes.filter((node) => node.takesNodes === true && node.id !== "" && node.id !== self);

const title = (node: NodeEntry) => node.name || node.id;

/** Said instead of the command, which reads that id: only the installer writes one. */
const NO_NODE_ID = "This machine has no node id, by which a primary adds it (--no-advertise leaves it out). "
  + "Run the installer again without --no-advertise, then open Ragon again.";

/** Said before the command when this person may not read the id that it needs. */
const CLOSED_NODE_ID = "This machine has a node id, but only an administrator may read it. "
  + "In PowerShell opened as administrator on this machine, run this to see it:";
const PUT_NODE_ID = "Put that id in place of <node id>.";

type Found = { state: "asking" | "looking" } | { state: "found"; primaries: NodeEntry[] } | { state: "failed"; why: string };

export function InstallQuestionPage(props: {
  question: InstallQuestion;
  list: () => Promise<NodeList>;
  /** Saves the answer; it reports its own failure, which never keeps anybody out of the app. */
  save: (kind: InstallKind) => Promise<void>;
  onDone: () => void;
  /** Goes on with a primary chosen: no answer yet, for this machine is not paired before that primary adds it. */
  onJoin: () => void;
}) {
  const [found, setFound] = useState<Found>({ state: "asking" });
  const [chosen, setChosen] = useState<NodeEntry | null>(null);
  const busy = useRef(false);
  /** One action at a time: a second click while the first is under way does nothing. */
  const once = async (action: () => Promise<void>) => {
    if (busy.current) return;
    busy.current = true;
    try {
      await action();
    } finally {
      busy.current = false;
    }
  };
  const look = () => once(async () => {
    setFound({ state: "looking" });
    try {
      setFound({ state: "found", primaries: primariesOf(await props.list(), props.question.self) });
    } catch (error) {
      setFound({ state: "failed", why: error instanceof Error ? error.message : String(error) });
    }
  });
  const finish = () => once(async () => {
    await props.save("first");
    props.onDone();
  });
  const none = found.state === "found" && found.primaries.length === 0;
  return (
    <div className="welcome-page install-question-page">
      <section className="welcome" role="dialog" aria-label={WORDS.question}>
        <header className="welcome-head"><RagonMark size={44} /></header>
        <h2>{WORDS.question}</h2>
        {found.state === "asking" ? (
          <div className="welcome-choices">
            <button className="welcome-choice" onClick={() => void finish()}>
              <span><strong>{WORDS.first}</strong><span className="welcome-body">{WORDS.alone_note}</span></span>
            </button>
            <button className="welcome-choice" onClick={() => void look()}>
              <span><strong>{WORDS.join}</strong><span className="welcome-body">{WORDS.join_note}</span></span>
            </button>
          </div>
        ) : null}
        {found.state === "looking" ? <p role="status">Looking for primaries on this network…</p> : null}
        {none ? <p role="status">{WORDS.none_found}</p> : null}
        {found.state === "failed" ? <p role="alert">Could not look for primaries: {found.why}</p> : null}
        {found.state === "found" && !none ? (
          <>
            <p id="install-primaries">{WORDS.found}</p>
            <div className="welcome-choices" role="radiogroup" aria-labelledby="install-primaries">
              {found.primaries.map((node) => (
                <button key={node.id} role="radio" aria-checked={chosen === node}
                  className={`welcome-choice${chosen === node ? " selected" : ""}`} onClick={() => setChosen(node)}>
                  <strong>{title(node)}</strong>
                </button>
              ))}
            </div>
          </>
        ) : null}
        {chosen && props.question.command === null ? <p role="alert">{NO_NODE_ID}</p> : null}
        {chosen && props.question.command !== null ? (
          <>
            {props.question.readId ? (
              <>
                <p>{CLOSED_NODE_ID}</p>
                <pre><code>{props.question.readId}</code></pre>
              </>
            ) : null}
            <p>{WORDS.finish.replace("{primary}", title(chosen))}</p>
            <pre><code>{props.question.command}</code></pre>
            {props.question.readId ? <p>{PUT_NODE_ID}</p> : null}
          </>
        ) : null}
        {found.state === "asking" || found.state === "looking" ? null : (
          <div className="buttons welcome-buttons">
            <button onClick={() => { setChosen(null); void look(); }}>Look again</button>
            {chosen
              ? <button className="primary" onClick={props.onJoin}>Continue</button>
              : <button className={none ? "primary" : ""} onClick={() => void finish()}>{WORDS.first}</button>}
          </div>
        )}
      </section>
    </div>
  );
}
