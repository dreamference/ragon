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

export const STRINGS = {
  panelTitle: "Ragon",
  viewContainerTitle: "Ragon",
  openInTabTitle: "Ragon: Open in editor tab",
  tabTitle: "Ragon",
  emptyBundle: "Ragon is loading.",
  containerNoRagon: "Ragon is not installed in this container. Install it here with the command below, then reload the window.",
  copyInstallCommand: "Copy install command",
  notInstalled: "Ragon is not installed on this machine",
  executableMustBeAbsolute: "ragon.executable must be an absolute path (~ is not expanded)",
  executableNotRunnable: "ragon.executable is not an executable file",
  acceptDiffTitle: "Ragon: Accept changes",
  acceptDiffShortTitle: "Accept",
  declineDiffTitle: "Ragon: Decline changes",
  declineDiffShortTitle: "Decline",
  reviewChangesTitle: "Ragon: Review changes",
  undoTurnChangesTitle: "Ragon: Undo turn's changes",
  compareAction: "Compare",
  noActiveThread: "Open a Ragon chat first.",
  noTurnToUndo: "No completed turn changes to undo.",
  saveOrRevertFirst: "Save or revert {file} first",
  dirtyBufferChangedOne: "Ragon updated {file} on disk while the editor has unsaved edits. Your unsaved buffer was kept.",
  dirtyBufferChangedMany: "Ragon updated {files} on disk while the editor has unsaved edits. Your unsaved buffers were kept.",
  compareDirtyTitle: "{file} (Unsaved Buffer ↔ Disk)",
  proposedDiffTitle: "{file} (Proposed by Ragon)",
  completedDiffTitle: "{file} (Before ↔ After)",
  turnDiffOne: "Ragon: Turn changes (1 file)",
  turnDiffMany: "Ragon: Turn changes ({count} files)",
  skippedModifiedOne: "Skipped {file} because it was modified since this turn.",
  skippedModifiedMany: "Skipped {files} because they were modified since this turn.",
  skippedDirtyOne: "Skipped {file} because it has unsaved editor edits.",
  skippedDirtyMany: "Skipped {files} because they have unsaved editor edits.",
  skippedSymlinkOne: "Skipped {file} because it is a symbolic link.",
  skippedSymlinkMany: "Skipped {files} because they are symbolic links.",
  skippedRefusedOne: "Skipped {file} because its path was refused ({reason}).",
  skippedRefusedMany: "Skipped {items} because their paths were refused.",
  skippedAmbiguousOne: "Skipped {file} because its reverse context hunk matched multiple locations.",
  skippedAmbiguousMany: "Skipped {files} because their reverse context hunks matched multiple locations.",
  skippedMixed: "Skipped {items}.",
  skipReasonDirty: "has unsaved editor edits",
  skipReasonSymlink: "symbolic link refused",
  skipReasonAmbiguous: "ambiguous context hunk",
  skipReasonModified: "modified since this turn",
  skipReasonRefused: "refused path",
  skipGitInternals: "path targets .git internals",
  skipOutsideWorkspace: "outside workspace",
} as const;

/** The two shell commands the install notice offers: code, not prose, so never translated. */
export const INSTALL_COMMAND_POSIX = "bash install.sh";
export const INSTALL_COMMAND_WINDOWS = "powershell -ExecutionPolicy Bypass -File .\\install.ps1";

/** Fills the `{name}` placeholders of a string; an unknown name is left as written. */
export function format(template: string, values: Readonly<Record<string, string | number>>): string {
  return template.replace(/\{([A-Za-z][A-Za-z0-9_]*)\}/g, (whole, name: string) => (Object.hasOwn(values, name) ? String(values[name]) : whole));
}

export type UndoSkipInput = string | { readonly path: string; readonly reason?: string };

type UndoSkipCategory = "modified" | "dirty" | "symlink" | "refused" | "ambiguous";

/** The category of an undo-skip reason, from the English reason text the undo code reports. */
function classifyUndoSkip(reason: string | undefined): UndoSkipCategory {
  if (!reason) return "modified";
  if (reason === "file has unsaved editor edits") return "dirty";
  if (reason.includes("symbolic link")) return "symlink";
  if (reason === "path is outside the workspace" || reason === "path targets .git internals") return "refused";
  if (reason.includes("ambiguous")) return "ambiguous";
  return "modified";
}

/** The operational messages of one language, with their placeholders filled: the same calls the English-only block had. */
export function messagesOf(text: Strings) {
  const refusal = (reason: string | undefined): string =>
    reason === "path targets .git internals" ? text.skipGitInternals : text.skipOutsideWorkspace;
  const reasonText = (reason: string | undefined): string => {
    switch (classifyUndoSkip(reason)) {
      case "dirty": return text.skipReasonDirty;
      case "symlink": return text.skipReasonSymlink;
      case "refused": return reason === undefined ? text.skipReasonRefused : refusal(reason);
      case "ambiguous": return text.skipReasonAmbiguous;
      case "modified": return text.skipReasonModified;
    }
  };
  return {
    containerNoRagon: text.containerNoRagon,
    copyInstallCommand: text.copyInstallCommand,
    notInstalled: text.notInstalled,
    executableMustBeAbsolute: text.executableMustBeAbsolute,
    executableNotRunnable: text.executableNotRunnable,
    acceptDiffTitle: text.acceptDiffTitle,
    acceptDiffShortTitle: text.acceptDiffShortTitle,
    declineDiffTitle: text.declineDiffTitle,
    declineDiffShortTitle: text.declineDiffShortTitle,
    reviewChangesTitle: text.reviewChangesTitle,
    undoTurnChangesTitle: text.undoTurnChangesTitle,
    compareAction: text.compareAction,
    noActiveThread: text.noActiveThread,
    noTurnToUndo: text.noTurnToUndo,
    saveOrRevertFirst: (file: string): string => format(text.saveOrRevertFirst, { file }),
    dirtyBufferChangedOnDisk: (files: readonly string[]): string =>
      files.length === 1 ? format(text.dirtyBufferChangedOne, { file: files[0] }) : format(text.dirtyBufferChangedMany, { files: files.join(", ") }),
    compareDirtyTitle: (file: string): string => format(text.compareDirtyTitle, { file }),
    proposedDiffTitle: (file: string): string => format(text.proposedDiffTitle, { file }),
    completedDiffTitle: (file: string): string => format(text.completedDiffTitle, { file }),
    turnDiffTitle: (count: number): string => (count === 1 ? text.turnDiffOne : format(text.turnDiffMany, { count })),
    undoSkippedNote: (skipped: readonly UndoSkipInput[]): string => {
      const items = skipped.map((entry) => (typeof entry === "string" ? { path: entry, reason: undefined } : entry));
      const categories = new Set(items.map((item) => classifyUndoSkip(item.reason)));
      const files = items.map((item) => item.path).join(", ");
      const one = items.length === 1;
      if (categories.size === 1) {
        const only = [...categories][0];
        if (only === "modified") return one ? format(text.skippedModifiedOne, { file: files }) : format(text.skippedModifiedMany, { files });
        if (only === "dirty") return one ? format(text.skippedDirtyOne, { file: files }) : format(text.skippedDirtyMany, { files });
        if (only === "symlink") return one ? format(text.skippedSymlinkOne, { file: files }) : format(text.skippedSymlinkMany, { files });
        if (only === "refused") {
          return one
            ? format(text.skippedRefusedOne, { file: files, reason: refusal(items[0].reason) })
            : format(text.skippedRefusedMany, { items: items.map((item) => `${item.path} (${refusal(item.reason)})`).join(", ") });
        }
        if (only === "ambiguous") return one ? format(text.skippedAmbiguousOne, { file: files }) : format(text.skippedAmbiguousMany, { files });
      }
      return format(text.skippedMixed, { items: items.map((item) => `${item.path} (${reasonText(item.reason)})`).join(", ") });
    },
  };
}

/** The operational messages for a VS Code UI language id. */
export function messagesFor(id: string | undefined) {
  return messagesOf(stringsFor(id));
}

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
