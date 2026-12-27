import { CLOSED, type Closed, type ScopeLine } from "./approval-scope";

/** The lines of an approval's scope (approval-scope.ts), the same on every card. */
export function ScopeLines({ lines }: { lines: readonly ScopeLine[] }) {
  return lines.length ? (
    <dl className="approval-scope">
      {lines.map((line) => <div key={line.label}><dt>{line.label}</dt><dd>{line.value}</dd></div>)}
    </dl>
  ) : null;
}

/** Why a card offers no Approve, and where the request can be answered; nothing when it is shown whole and its step is in progress. */
export function ScopeUnshown({ unshown, state, where }: { unshown: readonly string[]; state?: Closed; where: string }) {
  return (
    <>
      {state ? <p className="warn">{CLOSED[state]}</p> : null}
      {unshown.length ? <p className="warn">This request asks for something this card cannot show ({unshown.join(", ")}). {where}</p> : null}
    </>
  );
}
