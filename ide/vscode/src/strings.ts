/** Every user-facing string of the extension, in one module, and its 20 languages (IE-9). */

import en from "./i18n/en.json";
import zh from "./i18n/zh.json";
import hi from "./i18n/hi.json";
import es from "./i18n/es.json";
import ar from "./i18n/ar.json";
import fr from "./i18n/fr.json";
import bn from "./i18n/bn.json";
import pt from "./i18n/pt.json";
import id from "./i18n/id.json";
import ur from "./i18n/ur.json";
import ru from "./i18n/ru.json";
import de from "./i18n/de.json";
import ja from "./i18n/ja.json";
import pcm from "./i18n/pcm.json";
import mr from "./i18n/mr.json";
import vi from "./i18n/vi.json";
import te from "./i18n/te.json";
import sw from "./i18n/sw.json";
import ha from "./i18n/ha.json";
import tr from "./i18n/tr.json";

export const STRINGS = en;

/** The native diff and undo texts, English only: not yet part of the 20 language files. */
export const NATIVE_STRINGS = {
  nativeDiffAll: "Open all available diffs",
  nativeDiffProposed: "Proposed change",
  nativeDiffCompleted: "Completed change",
  nativeDiffUnavailable: "No native diff is available. The changes card can still show the patch text.",
  nativeUndoUnavailable: "There is no completed turn available to undo.",
  nativeUndoTurn: (id: string) => `Undo changes from turn ${id}?`,
  nativeUndoDetail: "Files the turn created are deleted, and files it deleted or moved are put back, on disk right away. Other files are changed in the editor, with Auto Save off: review them there before saving.",
  nativeUndoConfirm: "Undo changes",
  nativeUndoFailed: "The editor could not complete every edit. Review the affected files.",
  nativeUndoSkipped: (files: string[]) => `Undo skipped ${files.join("; ")}.`,
  nativeUndoSkipDetail: (file: string, reason: string) => `${file} (${reason})`,
  nativeUndoIncomplete: "change did not complete",
  nativeUndoUnsafePath: "path is outside the workspace or invalid",
  nativeUndoUnverified: "file or patch could not be verified",
  nativeUndoReplaced: "the file was there before the turn, which replaced it",
  nativeUndoMaybeReplaced: "it is not known whether the file was there before the turn",
  nativeUndoLinked: "its change belongs with a file that is skipped",
  nativeUndoLineEndings: "the original file mixes line endings, which the editor cannot restore",
  nativeUndoInterrupted: "the workspace or turn is no longer active",
  nativeUndoChanged: "file changed since the turn",
  nativeUndoEditor: "could not open the file in an editor",
  nativeUndoDirty: "editor has unsaved changes",
  nativeUndoAutoSave: "Auto Save is on",
  approvalDirty: (file: string) => `Save or revert ${file} first`,
  approvalGone: "This diff has no change waiting for an answer, or the change is no longer as shown. Answer in the Ragon panel.",
  approvalWhole: "Accept the whole request?",
  approvalAccept: "Accept",
  approvalAlso: (files: string[]) => `It also changes files this diff does not show: ${files.join(", ")}`,
  approvalGrant: (folder: string) => `It also allows writing in ${folder} for the rest of the session.`,
  dirtyLanded: (files: string[]) => `Ragon changed ${files.join(", ")} on disk. Your unsaved edits are still in the editor; saving them replaces that change.`,
  dirtyCompare: "Compare",
  dirtyCompareTitle: (file: string) => `${file} (on disk ↔ your unsaved edits)`,
} as const;


/** Shell commands, the same in every language. */
export const INSTALL_COMMANDS = {
  posix: "bash install.sh",
  windows: "powershell -ExecutionPolicy Bypass -File .\\install.ps1",
} as const;

export type StringKey = keyof typeof STRINGS;
export type Strings = Record<StringKey, string>;

/** Keys whose text is the product name alone: a language file may repeat the English value. */
export const SHARED_WITH_ENGLISH: readonly StringKey[] = ["panelTitle", "viewContainerTitle", "tabTitle"];

/** The site's languages, in the site's order; `en` is the base. */
export const LANGUAGES = ['en', 'zh', 'hi', 'es', 'ar', 'fr', 'bn', 'pt', 'id', 'ur', 'ru', 'de', 'ja', 'pcm', 'mr', 'vi', 'te', 'sw', 'ha', 'tr'] as const;
export type Language = (typeof LANGUAGES)[number];

/** Right-to-left languages, for the page's `dir`. */
export const RTL: readonly Language[] = ["ar", "ur"];

export const TABLES: Record<Language, Strings> = { en, zh, hi, es, ar, fr, bn, pt, id, ur, ru, de, ja, pcm, mr, vi, te, sw, ha, tr };

/** The language a VS Code UI language id (`vscode.env.language`, e.g. `pt-br`, `zh-tw`, `de`) selects; English when none. */
export function languageOf(id: string | undefined): Language {
  const base = (id ?? "").toLowerCase().split(/[-_]/)[0];
  return (LANGUAGES as readonly string[]).includes(base) ? (base as Language) : "en";
}

/** The strings for a VS Code UI language id. */
export function stringsFor(id: string | undefined): Strings {
  return TABLES[languageOf(id)];
}
