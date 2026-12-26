// Citations of the user's own documents that open (specs/DREAMFERENCE_RAGON_LOCAL_INDEX.md
// §8.3): the window names a document by its id (`documents/42`, from a `docs:` link the local
// file index gave the model), never by a path; `ragon docs locate` answers with the file only when
// it lies inside a configured collection, and the system's handler opens it.
import path from "node:path";

import { command } from "./platform";
import { execTimed, ONLY_READS, resultLost } from "../../shared/server";

/** A collection's name and a document's number, as `ragon-docs` writes them. */
export const DOCUMENT = /^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}\/\d{1,18}$/;

/** The file a cited document is, from `ragon docs locate <doc> --json`. */
export function locate(ragon: string, doc: unknown): Promise<string> {
  if (typeof doc !== "string" || !DOCUMENT.test(doc)) return Promise.reject(new Error("not a document"));
  return new Promise((resolve, reject) => {
    const started = command(ragon, ["docs", "locate", doc, "--json"]);
    execTimed(started.file, started.args, { timeout: 20_000, shell: started.shell, windowsHide: true, look: ONLY_READS }, (error, stdout, stderr) => {
      if (error) return reject(new Error(resultLost(error, stderr) ?? (String(stderr).trim().replace(/^ragon-docs: /, "") || error.message)));
      try {
        const answer = JSON.parse(String(stdout)) as { path?: unknown };
        if (typeof answer.path !== "string" || !path.isAbsolute(answer.path)) throw new Error("no path");
        resolve(answer.path);
      } catch {
        reject(new Error("the local file index gave no answer"));
      }
    });
  });
}

/** A collection's name, as `ragon-docs` makes them. */
export const COLLECTION = /^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}$/;

function ragonDocs(ragon: string, args: string[]): Promise<string> {
  return new Promise((resolve, reject) => {
    const started = command(ragon, ["docs", ...args]);
    execTimed(started.file, started.args, { timeout: 30_000, shell: started.shell, windowsHide: true, maxBuffer: 4 << 20, look: args[0] === "status" ? ONLY_READS : "Look at the folders and their state in Your documents." }, (error, stdout, stderr) => {
      const said = String(stdout).trim();
      if (error) return reject(new Error(resultLost(error, stderr) ?? (String(stderr).trim().replace(/^ragon-docs: /, "") || said || error.message)));
      resolve(said);
    });
  });
}

/**
 * Settings › Your documents (LOCAL_INDEX §8.3): the collections and their state, as
 * `ragon docs status --json` gives them; adding a folder, removing a collection (its index only, never
 * the files) and rebuilding one go through `ragon docs` too, which applies every rule of §5.
 */
export interface DocsCounts {
  documents: number;
  indexed: number;
  pending: number;
  failed: number;
  duplicates: number;
  skipped: number;
  chunks: number;
  embedded: number;
  needs_ocr_pages: number;
  needs_ocr_documents: number;
}

export interface DocsCollection {
  name: string;
  root: string;
  enabled: boolean;
  default: boolean;
  counts: DocsCounts;
  last_status: string | null;
  last_run: number | null;
  disk_bytes: number;
}

export interface DocsStatus {
  collections: DocsCollection[];
  runtime_missing: string | null;
}

const COUNT_KEYS: readonly (keyof DocsCounts)[] = [
  "documents",
  "indexed",
  "pending",
  "failed",
  "duplicates",
  "skipped",
  "chunks",
  "embedded",
  "needs_ocr_pages",
  "needs_ocr_documents",
];

function validCollection(entry: unknown): entry is DocsCollection {
  if (!entry || typeof entry !== "object") return false;
  const c = entry as Record<string, unknown>;
  if (typeof c.name !== "string" || !COLLECTION.test(c.name)) return false;
  if (typeof c.root !== "string" || !path.isAbsolute(c.root)) return false;
  if (typeof c.enabled !== "boolean" || typeof c.default !== "boolean") return false;
  if (c.last_status !== null && typeof c.last_status !== "string") return false;
  if (c.last_run !== null && typeof c.last_run !== "number") return false;
  if (typeof c.disk_bytes !== "number") return false;
  if (!c.counts || typeof c.counts !== "object") return false;
  const counts = c.counts as Record<string, unknown>;
  return COUNT_KEYS.every((key) => typeof counts[key] === "number");
}

export async function docsStatus(ragon: string): Promise<DocsStatus> {
  const raw = await ragonDocs(ragon, ["status", "--json"]);
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw new Error("the local file index gave no answer");
  }
  if (!parsed || typeof parsed !== "object") throw new Error("the local file index gave no answer");
  const answer = parsed as Record<string, unknown>;
  if (!Array.isArray(answer.collections) || !answer.collections.every(validCollection)) {
    throw new Error("the local file index gave no answer");
  }
  if (answer.runtime_missing !== null && typeof answer.runtime_missing !== "string") {
    throw new Error("the local file index gave no answer");
  }
  return answer as unknown as DocsStatus;
}

export function docsAdd(ragon: string, folder: unknown): Promise<string> {
  if (typeof folder !== "string" || !path.isAbsolute(folder) || folder.length > 4096) return Promise.reject(new Error("name a folder by its full path"));
  return ragonDocs(ragon, ["add", folder]);
}

/**
 * A project's knowledge folder as a collection of its own (DESKTOP_PARITY_CLAUDE §4.7), so the agent's
 * `docs_search` finds passages in it: made with its first file, indexed again when files come or go,
 * removed with its last. A `ragon-docs` older than the knowledge folder's exception refuses it; the
 * files are still read as files then, so a refusal is only logged.
 */
export async function syncKnowledge(ragon: string, folder: string, name: string, files: number): Promise<void> {
  if (!COLLECTION.test(name)) throw new Error("not a collection");
  if (files === 0) {
    await ragonDocs(ragon, ["remove", name]).catch(() => "");
    return;
  }
  await ragonDocs(ragon, ["add", folder, "--name", name]).catch((error: Error) => {
    if (!/already/i.test(error.message)) throw error;
    return "";
  });
  await ragonDocs(ragon, ["reindex", name]);
}

export function docsRemove(ragon: string, name: unknown): Promise<string> {
  if (typeof name !== "string" || !COLLECTION.test(name)) return Promise.reject(new Error("not a collection"));
  return ragonDocs(ragon, ["remove", name]);
}

export function docsReindex(ragon: string, name: unknown): Promise<string> {
  if (typeof name !== "string" || !COLLECTION.test(name)) return Promise.reject(new Error("not a collection"));
  return ragonDocs(ragon, ["reindex", name]);
}
