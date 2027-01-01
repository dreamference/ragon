import { settingsEn } from "./strings";

export interface SettingField { name: string; kind: string; value: number | boolean | null; default: number | boolean | null; help: string; restart: boolean }
export interface SettingsAnswer { fields: SettingField[]; raw: string; note: string }
export interface SettingsApi {
  get(section: string): Promise<SettingsAnswer>;
  set(section: string, values: Record<string, number | boolean>): Promise<{ summary?: string; error?: string; restart?: boolean }>;
}

/** The range of an `int:A..B` kind; null for `bool`. */
export function rangeOf(kind: string): [number, number] | null {
  const match = /^int:(-?\d+)\.\.(-?\d+)$/.exec(kind);
  return match ? [Number(match[1]), Number(match[2])] : null;
}

/** The text a field's draft is refused with, or null when it is fine (the same rule as the three checkers). */
export function refusal(field: SettingField, draft: unknown): string | null {
  const range = rangeOf(field.kind);
  if (!range) return typeof draft === "boolean" ? null : settingsEn.outOfRange;
  const ok = typeof draft === "number" && Number.isInteger(draft) && draft >= range[0] && draft <= range[1];
  return ok ? null : settingsEn.outOfRange;
}

/** The changed fields only; null when any draft is out of range, so nothing is sent. */
export function changes(fields: SettingField[], drafts: Record<string, unknown>): Record<string, number | boolean> | null {
  const out: Record<string, number | boolean> = {};
  for (const field of fields) {
    if (!(field.name in drafts)) continue;
    if (refusal(field, drafts[field.name])) return null;
    if (drafts[field.name] !== field.value) out[field.name] = drafts[field.name] as number | boolean;
  }
  return out;
}

export const needsRestart = (fields: SettingField[], sent: Record<string, unknown>): boolean =>
  fields.some((field) => field.name in sent && field.restart);

/** Saves the form: refuses locally without a request when a value is out of range. */
export async function save(api: SettingsApi, section: string, fields: SettingField[], drafts: Record<string, unknown>) {
  const values = changes(fields, drafts);
  if (!values) return { error: settingsEn.outOfRange };
  return api.set(section, values);
}
