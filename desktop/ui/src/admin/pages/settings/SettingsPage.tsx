import { settingsEn } from "./strings";
import { rangeOf, type SettingsAnswer } from "./model";

/** One section's form: help, range and restart note per field; the raw file sits in a read-only box. */
export function SettingsForm({ section, answer }: { section: string; answer: SettingsAnswer }) {
  if (answer.fields.length === 0) return <p className="admin-help">{answer.note || settingsEn.empty}</p>;
  return (
    <form className="admin-settings" aria-label={`${settingsEn.title}: ${section}`}>
      {answer.fields.map((field) => {
        const range = rangeOf(field.kind);
        const id = `setting-${section}-${field.name}`;
        return (
          <div key={field.name} className="admin-field">
            <label htmlFor={id}>{field.name}</label>
            {range
              ? <input id={id} type="number" min={range[0]} max={range[1]} step={1} defaultValue={Number(field.value)} />
              : <input id={id} type="checkbox" defaultChecked={Boolean(field.value)} />}
            <p className="admin-help">{field.help}{range ? ` ${settingsEn.range(range[0], range[1])}.` : ""}</p>
            <p className="admin-restart">{field.restart ? settingsEn.restartNeeded : settingsEn.noRestart}</p>
          </div>
        );
      })}
      <button type="submit">{settingsEn.save}</button>
      <details>
        <summary>{settingsEn.advanced}</summary>
        <textarea readOnly aria-readonly="true" value={answer.raw} rows={10} />
      </details>
    </form>
  );
}
