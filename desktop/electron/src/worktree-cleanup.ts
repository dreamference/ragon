import path from "node:path";
import type { Prefs } from "./prefs";
import * as userFs from "./userfs";
import * as worktree from "./worktree";
import { ACROSS_REPOS_KEY, cleanupPool, cleanupVictims, protectedOwners, worktreeSettings } from "../../ui/src/worktrees";

export interface RemoveRequest {
  sourceCwd: string;
  checkout: string;
  root: string | null;
  snapshot: string | null;
  preview?: boolean;
  confirmedIgnored?: number;
  leaving?: string;
}

export interface CleanupRequest {
  sourceCwd: string;
  otherSources: string[];
  spare: string;
  running: string[];
  shown: string | null;
  /** When each chat was last active, in seconds, as the window lists it. */
  activity?: Record<string, number>;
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

/** What the app-server answers about a checkout's chat. A turn may run in another window or client. */
function ownerStatus(owner: string, reply: unknown): { state: "active" | "idle" | "missing" } | { state: "unknown"; reason: string } {
  const error = record(record(reply)?.error);
  if (error) {
    // A metadata-only read says this only after checking both persisted and live threads.
    if (error.code === -32600 && error.message === `thread not loaded: ${owner}`) return { state: "missing" };
    return { state: "unknown", reason: typeof error.message === "string" ? error.message : "cannot read the chat's status" };
  }
  const type = record(record(record(record(reply)?.result)?.thread)?.status)?.type;
  if (typeof type !== "string") return { state: "unknown", reason: "cannot read the chat's status" };
  return { state: type === "active" ? "active" : "idle" };
}

/** Serializes automatic deletion and saves from every window of this app. */
export class WorktreeCleanup {
  private pending: Promise<void> = Promise.resolve();

  serialize<T>(operation: () => T | Promise<T>): Promise<T> {
    const result = this.pending.then(operation);
    this.pending = result.then(() => {}, () => {});
    return result;
  }

  remove(
    message: RemoveRequest,
    prefs: Pick<Prefs, "readWorktreeProtection">,
    resolveFolder: (source: string) => Promise<string>,
    resolveRoot: (root: string | null) => string,
    /** The agent home whose sessions keep the checkout they work in. */
    home: string | null,
  ) {
    return this.serialize(async () => {
      const source = await resolveFolder(message.sourceCwd);
      const root = resolveRoot(message.root);
      const protection = prefs.readWorktreeProtection();
      if (!protection) throw Error("Cannot read the chat’s worktree links.");
      let previous = false;
      for (const [id, link] of Object.entries(protection.worktreeThreads)) {
        if (await userFs.samePath(link.checkout, message.checkout)) {
          if (link.location === "local") previous ||= link.handedOff === true;
          else if (id !== message.leaving || id !== message.snapshot || message.preview) {
            throw Error("A chat is using this worktree.");
          }
        }
        if (link.location === "local" && typeof link.source === "string" &&
            await userFs.samePath(link.source, message.checkout)) throw Error("A chat is using this checkout.");
      }
      // The clean-up may have removed the leaving chat's worktree already: its snapshot stays the answer.
      const link = message.leaving === undefined ? undefined : protection.worktreeThreads[message.leaving];
      if (!message.preview && typeof link?.snapshot === "string" && await userFs.samePath(link.checkout, message.checkout) &&
          (await userFs.present(message.checkout)) === false) return link.snapshot;
      if (message.preview || previous || message.confirmedIgnored !== undefined) {
        await worktree.checkManaged(source, message.checkout, root);
        const count = await worktree.ignoredCount(message.checkout);
        if (message.preview) return count;
        if (count > 0 && count !== message.confirmedIgnored) throw Error("Ignored files changed. Check them before removing this worktree.");
      }
      return worktree.remove(source, message.checkout, root, message.snapshot, home);
    });
  }

  run(
    request: CleanupRequest,
    prefs: Pick<Prefs, "readWorktreeProtection" | "write">,
    readConfig: () => Promise<unknown>,
    resolveRoot: (root: string | null) => string,
    readThread: (threadId: string) => Promise<unknown>,
    /** Holds the chat and its checkout against a send or a hand-off until the answer is called; null while they are in use. */
    claim: (threadId: string, checkout: string) => (() => void) | null,
    /** The agent home whose sessions keep the checkout they work in. */
    home: string | null,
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
      const localSources = Object.values(saved.worktreeThreads).flatMap((link) =>
        link.location === "local" && typeof link.source === "string" ? [link.source] : []);
      const entries: worktree.Listed[] = [];
      for (const entry of listed) {
        if (!entry.owner) continue;
        const checkout = saved.worktreeThreads[entry.owner]?.checkout;
        if (!checkout) continue;
        if (checkout !== entry.root && !(await userFs.sameFolders(checkout, [entry.root]).catch(() => [])).length) continue;
        if ((saved.worktreeThreads[entry.owner].handedOff && saved.worktreeThreads[entry.owner].location === "local") || checkout === spare || saved.permanentWorktrees.includes(checkout)) kept.add(entry.owner);
        // Another chat may work in this checkout as its Local, as `remove` checks too.
        for (const local of localSources) if (await userFs.samePath(local, entry.root)) kept.add(entry.owner);
        entries.push(entry);
      }
      const byRoot = new Map(entries.map((entry) => [entry.root, entry]));
      // A checkout is as recent as its chat: the folder's own time stands still while the chat works in the files below it.
      const activity = record(request.activity);
      const ranked = entries.map((entry) => {
        const active = activity?.[entry.owner ?? ""];
        return typeof active === "number" && Number.isFinite(active) ? { ...entry, modified: Math.max(entry.modified, active * 1000) } : entry;
      });
      let excess = entries.length - Math.max(1, settings.keep);
      let statusFailureShown = false;
      // Every candidate is offered, oldest first: a chat found active gives its slot to the next one.
      for (const checkout of cleanupVictims(ranked, 1, kept, saved.permanentWorktrees, spare)) {
        if (excess <= 0) break;
        const entry = byRoot.get(checkout);
        if (!entry?.owner) continue;
        const { owner, sourceRoot } = entry;
        let status: ReturnType<typeof ownerStatus>;
        try {
          status = ownerStatus(owner, await readThread(owner));
        } catch (error) {
          // No reply at all: nothing more can be verified, and saved settings wait for this pass.
          result.errors.push(error instanceof Error ? error.message : String(error));
          break;
        }
        // The chat may be open in another window, and a turn, a send or a hand-off may have started after the window's list was made, or while the reply was on its way.
        const release = status.state === "active" ? null : claim(owner, checkout);
        if (!release) continue;
        try {
          // An unknown status uses up its slot, so a newer checkout is not removed in its place.
          excess -= 1;
          if (status.state === "unknown") {
            if (!statusFailureShown) result.errors.push(status.reason);
            statusFailureShown = true;
            continue;
          }
          const snapshot = await worktree.remove(sourceRoot, checkout, root, owner, home);
          saved.worktreeThreads[owner] = { ...saved.worktreeThreads[owner], snapshot };
          result.removed.push({ thread: owner, checkout: saved.worktreeThreads[owner].checkout, snapshot });
          // Saved at once: the app may be ended before the pass is over, and Restore needs the snapshot.
          prefs.write({ worktreeThreads: saved.worktreeThreads });
        } catch (error) {
          result.errors.push(error instanceof Error ? error.message : String(error));
        } finally {
          release();
        }
      }
      return result;
    });
  }
}
