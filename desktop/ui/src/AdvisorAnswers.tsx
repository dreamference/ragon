import type { AdvisorEntry } from "./store";

export function AdvisorAnswers({ entries }: { entries?: AdvisorEntry[] }) {
  if (!entries?.length) return null;
  return (
    <div aria-label="Advisor" className="advisor-answers" role="region">
      {entries.map((entry) => (
        <div key={entry.id} className="turn-note" aria-busy={!entry.complete}>
          <strong>Advisor</strong>
          <div className="advisor-answer-text">{entry.text}</div>
        </div>
      ))}
    </div>
  );
}
