// What the New project dialog's Context box holds (ProjectDialog.tsx): files the user added with +
// or dropped, and the files of dropped folders with their layout kept. They are copied into the
// project's own folder once it exists (bridge.projectFolders.write); nothing here names a path on any
// machine, only paths relative to the project.

/** At most this many files are added at once, and each at most 25 MB (the node's limit, project_folders.rs). */
export const MAX_FILES = 2000;
export const FILE_LIMIT_MB = 25;

/** One file to copy, at `path` inside the project (`/`-separated). */
export interface ContextFile {
  file: File;
  path: string;
}

/** One row of the Context box: a file, or a dropped folder with every file in it. */
export interface ContextItem {
  key: string;
  name: string;
  folder: boolean;
  files: ContextFile[];
}

/** The parts of the File and Directory Entries API a drop gives (webkitGetAsEntry). */
export interface DropEntry {
  name: string;
  isFile: boolean;
  isDirectory: boolean;
  file?: (done: (file: File) => void, failed?: (error: unknown) => void) => void;
  createReader?: () => { readEntries: (done: (entries: DropEntry[]) => void, failed?: (error: unknown) => void) => void };
}

/** Rows from plain files (the + button's chooser, or a drop with no entries). */
export function itemsFromFiles(files: Iterable<File>): ContextItem[] {
  return Array.from(files, (file) => ({ key: `f:${file.name}:${file.size}:${file.lastModified}`, name: file.name, folder: false, files: [{ file, path: file.name }] }));
}

function fileOf(entry: DropEntry): Promise<File> {
  return new Promise((resolve, reject) => entry.file!(resolve, reject));
}

async function children(entry: DropEntry): Promise<DropEntry[]> {
  const reader = entry.createReader!();
  const all: DropEntry[] = [];
  // readEntries answers in batches until it answers none.
  for (;;) {
    const batch = await new Promise<DropEntry[]>((resolve, reject) => reader.readEntries(resolve, reject));
    if (batch.length === 0) return all;
    all.push(...batch);
  }
}

/** Every file under a dropped folder, with its path from the folder's own name; `.git` is left out (a repository comes in by a clone). */
async function walk(entry: DropEntry, prefix: string, into: ContextFile[], budget: { left: number; hit: boolean }): Promise<void> {
  for (const child of await children(entry)) {
    if (budget.left <= 0) {
      budget.hit = true;
      return;
    }
    if (child.name.toLowerCase() === ".git") continue;
    const path = `${prefix}/${child.name}`;
    if (child.isDirectory && child.createReader) await walk(child, path, into, budget);
    else if (child.isFile && child.file) {
      into.push({ file: await fileOf(child), path });
      budget.left--;
    }
  }
}

/** Rows from dropped entries; `truncated` when more than MAX_FILES (counting `already`) were dropped. */
export async function itemsFromEntries(entries: DropEntry[], already = 0): Promise<{ items: ContextItem[]; truncated: boolean }> {
  const budget = { left: MAX_FILES - already, hit: false };
  const items: ContextItem[] = [];
  for (const entry of entries) {
    if (budget.left <= 0) return { items, truncated: true };
    if (entry.isDirectory && entry.createReader) {
      const files: ContextFile[] = [];
      await walk(entry, entry.name, files, budget);
      if (files.length) items.push({ key: `d:${entry.name}:${files.length}`, name: entry.name, folder: true, files });
    } else if (entry.isFile && entry.file) {
      const file = await fileOf(entry);
      items.push(...itemsFromFiles([file]));
      budget.left--;
    }
  }
  return { items, truncated: budget.hit };
}

/** The entries of a drop, when the browser gives them (every current one does); else null. */
export function dropEntries(transfer: DataTransfer): DropEntry[] | null {
  const items = Array.from(transfer.items ?? []);
  if (!items.length || typeof items[0].webkitGetAsEntry !== "function") return null;
  return items.map((item) => item.webkitGetAsEntry() as unknown as DropEntry | null).filter((entry): entry is DropEntry => entry !== null);
}
