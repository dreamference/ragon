import path from "node:path";
import type { Prefs } from "./prefs";
import * as userFs from "./userfs";
import * as worktree from "./worktree";
import { ACROSS_REPOS_KEY, cleanupPool, cleanupVictims, protectedOwners, worktreeSettings } from "../../ui/src/worktrees";

export interface CleanupRequest {
  sourceCwd: string;
  otherSources: string[];
  spare: string;
  running: string[];
  shown: string | null;
}

export interface CleanupResult {
  removed: { thread: string; checkout: string; snapshot: string | null }[];
  errors: string[];
}

function record(value: unknown): Record<string, unknown> | null {
  return typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null;
}

/** Missing settings in a valid config use the normal defaults. An unavailable or malformed config cannot authorize removal. */
function cleanupSettings(reply: unknown) {
  const config = record(record(reply)?.config);
  if (!config) return null;
  const desktop = record(config.desktop);
  if (config.desktop != null && !desktop) return null;
  const root = desktop?.["git-worktree-root"];
  const keep = desktop?.["worktree-keep-count"];
  if (root != null && typeof root !== "string") return null;
  if (keep !== undefined && (typeof keep !== "number" || !Number.isSafeInteger(keep) || keep < 1)) return null;
  for (const key of ["worktree-auto-cleanup-enabled", ACROSS_REPOS_KEY]) {
    if (desktop?.[key] !== undefined && typeof desktop[key] !== "boolean") return null;
  }
  return worktreeSettings(desktop);
}

/** Serializes automatic deletion and saves from every window of this app. */
export class WorktreeCleanup {
  private pending: Promise<void> = Promise.resolve();

  serialize<T>(operation: () => T | Promise<T>): Promise<T> {
    const result = this.pending.then(operation);
    this.pending = result.then(() => {}, () => {});
    return result;
  }

  run(
    request: CleanupRequest,
    prefs: Pick<Prefs, "readWorktreeProtection" | "write">,
    readConfig: () => Promise<unknown>,
    resolveRoot: (root: string | null) => string,
  ): Promise<CleanupResult> {
    return this.serialize(async () => {
      const result: CleanupResult = { removed: [], errors: [] };
      const settings = cleanupSettings(await readConfig());
      const saved = prefs.readWorktreeProtection();
      if (!settings?.autoCleanup || !saved) return result;
      const root = resolveRoot(settings.root);
      const { sourceCwd, otherSources, spare, running, shown } = request;
      if (!path.isAbsolute(sourceCwd)) throw new Error("not a folder");
      const sources = settings.acrossRepos
        ? [...new Set([sourceCwd, ...otherSources.filter((source) => typeof source === "string" && path.isAbsolute(source))])]
        : [sourceCwd];
      const listed = cleanupPool(await Promise.all(sources.map((source, index) =>
        worktree.list(source, root).catch((error) => {
          if (index === 0) throw error;
          return [];
        }),
      )));
      const kept = protectedOwners(running, shown, saved.pinnedThreads);
      const entries: worktree.Listed[] = [];
      for (const entry of listed) {
        if (!entry.owner) continue;
        const checkout = saved.worktreeThreads[entry.owner]?.checkout;
        if (!checkout) continue;
        if (checkout !== entry.root && !(await userFs.sameFolders(checkout, [entry.root]).catch(() => [])).length) continue;
        if (checkout === spare || saved.permanentWorktrees.includes(checkout)) kept.add(entry.owner);
        entries.push(entry);
      }
      const byRoot = new Map(entries.map((entry) => [entry.root, entry]));
      for (const checkout of cleanupVictims(entries, settings.keep, kept, saved.permanentWorktrees, spare)) {
        const entry = byRoot.get(checkout);
        if (!entry?.owner) continue;
        const { owner, sourceRoot } = entry;
        try {
          const snapshot = await worktree.remove(sourceRoot, checkout, root, owner);
          saved.worktreeThreads[owner] = { ...saved.worktreeThreads[owner], snapshot };
          result.removed.push({ thread: owner, checkout: saved.worktreeThreads[owner].checkout, snapshot });
        } catch (error) {
          result.errors.push(error instanceof Error ? error.message : String(error));
        }
      }
      if (result.removed.length) {
        try {
          prefs.write({ worktreeThreads: saved.worktreeThreads });
        } catch (error) {
          result.errors.push(error instanceof Error ? error.message : String(error));
        }
      }
      return result;
    });
  }
}
