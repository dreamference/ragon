import { useEffect, useId, useState } from "react";
import { askAnchor } from "../../ask/anchors";
import type { AdminTransport } from "../../transport";
import { settingsEn as t } from "./strings";
import { changes, rangeOf, type SettingsAnswer } from "./model";

type Values = Record<string, number | boolean>;

export function SettingsForm({ section, answer, apply, filter = "" }: {
  section: string; answer: SettingsAnswer; filter?: string; apply?(values: Values): Promise<string>;
}) {
  const rawLabel = useId();
  const [draft, setDraft] = useState<Values>({});
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const values = changes(answer.fields, draft);
  const changed = values && Object.keys(values).length > 0;
  const fields = answer.fields.filter(field => (field.name + " " + field.help).toLowerCase().includes(filter.trim().toLowerCase()));
  return <form className="admin-settings" aria-label={t.title} onSubmit={async event => {
    event.preventDefault();
    if (!apply || !changed || busy) return;
    setBusy(true);
    try { setNote(await apply(values)); setDraft({}); }
    catch { setNote(t.failed); } finally { setBusy(false); }
  }}>
    <fieldset disabled={busy || !apply}>
      {fields.map(field => {
        const range = rangeOf(field.kind);
        const id = `setting-${section}-${field.name}`;
        const value = draft[field.name] ?? field.value;
        const update = (next: number | boolean) => { setDraft({ ...draft, [field.name]: next }); setNote(""); };
        return <div key={id} className="admin-field">
          <label htmlFor={id}>{field.name}</label>
          {range ? <input id={id} data-ask-part="settings.set" data-admin-control={id} type="number" min={range[0]} max={range[1]} step={1}
            value={value === null || Number.isNaN(value) ? "" : Number(value)} onChange={e => update(e.target.valueAsNumber)} />
            : <input id={id} data-ask-part="settings.set" data-admin-control={id} type="checkbox" checked={Boolean(value)} onChange={e => update(e.target.checked)} />}
          <p className="admin-help">{field.help} {range && t.range(...range)}</p>
          {field.restart && <p className="admin-restart">{t.restartNeeded}</p>}
        </div>;
      })}
      {!fields.length && <p>{answer.fields.length ? t.none : answer.note || t.empty}</p>}
      {apply && <><button {...askAnchor("settings", "settings.set")} data-admin-control="settings.save" disabled={!changed}>{t.save}</button>
        <button {...askAnchor("settings", "settings.cancel")} data-admin-control="settings.cancel" type="button" disabled={!Object.keys(draft).length}
          onClick={() => { setDraft({}); setNote(""); }}>{t.cancel}</button></>}
    </fieldset>
    {note && <p role="status">{note}</p>}
    <details><summary id={rawLabel}>{t.advanced}</summary><textarea data-ask-part="settings.get" readOnly aria-labelledby={rawLabel} aria-readonly="true" value={answer.raw} rows={10} /></details>
  </form>;
}

export function SettingsPage({ node, transport, editable }: { node: string; transport: AdminTransport; editable: boolean }) {
  const [section, setSection] = useState<keyof typeof t.groups>("server");
  const [filter, setFilter] = useState("");
  return <section {...askAnchor("settings", "settings.get")}><label>{t.group} <select value={section} {...askAnchor("settings", "settings.group")} data-admin-control="settings.group"
    onChange={e => setSection(e.target.value as keyof typeof t.groups)}>
    {Object.entries(t.groups).map(([id, name]) => <option key={id} value={id}>{name}</option>)}</select></label>
    <label>{t.search} <input {...askAnchor("settings", "settings.search")} data-admin-control="settings.search" type="search" value={filter} onChange={e => setFilter(e.target.value)} /></label>
    <SettingsGroup key={section} {...{ section, node, transport, editable, filter }} />
  </section>;
}

async function readSettings(transport: AdminTransport, node: string, section: string): Promise<SettingsAnswer> {
  const data = await transport.read(node, "settings.get", { section }) as SettingsAnswer;
  if (!data || !Array.isArray(data.fields) || typeof data.raw !== "string" ||
    !data.fields.every(f => f && typeof f.name === "string" && typeof f.help === "string" &&
      (f.kind === "bool" ? typeof f.value === "boolean" : rangeOf(f.kind) !== null && (typeof f.value === "number" || (f.name === "numSpeculativeTokens" && f.value === null))))) throw Error();
  return data;
}

export async function writeSettings(transport: AdminTransport, node: string, section: string, values: Values) {
  const reply = await transport.run({ node, action: "settings.set", inputs: { section, values } });
  if ("stepUp" in reply || reply.ok === false || reply.greyed) throw Error();
  try { return { updated: await readSettings(transport, node, section), note: reply.summary }; }
  catch { return { updated: undefined, note: t.savedRefreshFailed }; }
}

function SettingsGroup({ section, node, transport, editable, filter }: {
  section: string; node: string; transport: AdminTransport; editable: boolean; filter: string;
}) {
  const [answer, setAnswer] = useState<SettingsAnswer>();
  const [failed, setFailed] = useState(false);
  const [stale, setStale] = useState(false);
  const [reload, setReload] = useState(0);
  useEffect(() => {
    let active = true;
    void readSettings(transport, node, section).then(data => {
      if (active) { setAnswer(data); setStale(false); setFailed(false); }
    }).catch(() => { if (active) setFailed(true); });
    return () => { active = false; };
  }, [node, transport, section, reload]);
  if (!answer) return <p role="status">{failed ? t.failed : t.loading}</p>;
  const apply = async (values: Values) => {
    const result = await writeSettings(transport, node, section, values);
    if (result.updated) setAnswer(result.updated);
    else setStale(true);
    return result.note;
  };
  return <>{stale && <button data-admin-control={`settings.reload.${section}`} onClick={() => setReload(count => count + 1)}>{t.reload}</button>}
    <SettingsForm {...{ section, answer, filter }} apply={editable && !stale ? apply : undefined} /></>;
}
