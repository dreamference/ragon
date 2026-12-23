// The installer's question at the app's first start, on a Mac or Windows node whose installer had
// nobody to ask (FRONTDOOR R2, OP25): "First machine" or "Add to my cluster". The second lists the
// clusters on the network, which is the first time the app browses, and says what to run on the
// chosen one: these nodes cannot ask for a pairing themselves yet.
import { useRef, useState } from "react";

import type { InstallKind, InstallQuestion, NodeEntry, NodeList } from "./bridge";
import { RagonMark } from "./icons";
import { INSTALL_WORDS as WORDS } from "./installWords";

/** The clusters to offer: what answered, without this machine. */
export const clustersOf = (list: NodeList, self: string | null): NodeEntry[] =>
  list.nodes.filter((node) => node.name !== "" && (self === null || node.id !== self));

type Found = { state: "asking" | "looking" } | { state: "found"; clusters: NodeEntry[] } | { state: "failed"; why: string };

export function InstallQuestionPage(props: {
  question: InstallQuestion;
  list: () => Promise<NodeList>;
  /** Saves the answer; it reports its own failure, which never keeps anybody out of the app. */
  save: (kind: InstallKind) => Promise<void>;
  onDone: () => void;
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
      setFound({ state: "found", clusters: clustersOf(await props.list(), props.question.self) });
    } catch (error) {
      setFound({ state: "failed", why: error instanceof Error ? error.message : String(error) });
    }
  });
  const finish = (kind: InstallKind) => once(async () => {
    await props.save(kind);
    props.onDone();
  });
  const none = found.state === "found" && found.clusters.length === 0;
  return (
    <div className="welcome-page">
      <section className="welcome" role="dialog" aria-label={WORDS.question}>
        <header className="welcome-head"><RagonMark size={44} /></header>
        <h2>{WORDS.question}</h2>
        {found.state === "asking" ? (
          <div className="welcome-choices">
            <button className="welcome-choice" onClick={() => void finish("first")}>
              <span><strong>{WORDS.first}</strong><span className="welcome-body">{WORDS.first_note}</span></span>
            </button>
            <button className="welcome-choice" onClick={() => void look()}>
              <span><strong>{WORDS.join}</strong><span className="welcome-body">{WORDS.join_note}</span></span>
            </button>
          </div>
        ) : null}
        {found.state === "asking" || none ? <p>{WORDS.alone_note}</p> : null}
        {found.state === "looking" ? <p role="status">Looking for clusters on this network…</p> : null}
        {none ? <p role="status">{WORDS.none_found}</p> : null}
        {found.state === "failed" ? <p role="alert">Could not look for clusters: {found.why}</p> : null}
        {found.state === "found" && !none ? (
          <>
            <p id="install-clusters">{WORDS.found}</p>
            <div className="welcome-choices" role="radiogroup" aria-labelledby="install-clusters">
              {found.clusters.map((node) => (
                <button key={node.id || node.name} role="radio" aria-checked={chosen === node}
                  className={`welcome-choice${chosen === node ? " selected" : ""}`} onClick={() => setChosen(node)}>
                  <strong>{node.name}</strong>
                </button>
              ))}
            </div>
          </>
        ) : null}
        {chosen ? (
          <>
            <p>{WORDS.finish.replace("{primary}", chosen.name)}</p>
            <pre><code>{props.question.command}</code></pre>
          </>
        ) : null}
        {found.state === "asking" || found.state === "looking" ? null : (
          <div className="buttons welcome-buttons">
            <button onClick={() => { setChosen(null); void look(); }}>Look again</button>
            {chosen
              ? <button className="primary" onClick={() => void finish("join")}>Continue</button>
              : <button className={none ? "primary" : ""} onClick={() => void finish("first")}>{WORDS.first}</button>}
          </div>
        )}
      </section>
    </div>
  );
}
