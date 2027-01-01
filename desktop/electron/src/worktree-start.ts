import path from "node:path";

import type { Prefs } from "./prefs";
import * as userFs from "./userfs";
import * as worktree from "./worktree";

/** A managed worktree made for a new chat whose link was never saved: the start failed, or the app was closed (tracker #6463). */
export interface CutOffStart extends worktree.StartRecord {
  checkout: string;
  /** The chat the checkout was given to, when the start came that far. */
  owner: string | null;
  /** The checkout was still being made: files may be missing. */
  incomplete: boolean;
}

/** The window a start belongs to. */
interface Starter { isDestroyed(): boolean }

/** The starts of new chats in new worktrees: each is on disk from before its checkout is made until the link is saved and any pending setup launches. */
export class WorktreeStarts {
  private readonly running = new Map<string, Starter>();
  private readonly launching = new Set<string>();

  constructor(private readonly prefs?: Prefs) {}

  private previousRoots(): string[] {
    const roots = this.prefs?.read().worktreeStartRoots;
    return Array.isArray(roots) ? roots.filter((root): root is string => typeof root === "string" && path.isAbsolute(root)) : [];
  }

  private isRunning(checkout: string): boolean {
    return this.running.get(checkout)?.isDestroyed() === false;
  }

  /** Makes the checkout of a new chat in `folder`. The start runs until `end`, or until its window is closed. */
  async create(options: worktree.CreateOptions, folder: string, starter: Starter, setup?: string): Promise<worktree.Created> {
    const root = worktree.checkWorktreeRoot(options.worktreeRoot);
    const previousRoots = this.previousRoots();
    if (!previousRoots.includes(root)) this.prefs?.write({ worktreeStartRoots: [...previousRoots, root] });
    let checkout: string | null = null;
    const reserved = (place: string) => {
      checkout = place;
      this.running.set(place, starter);
    };
    try {
      return await worktree.create({ ...options, start: { folder, reserved, setup } });
    } catch (error) {
      if (checkout) this.running.delete(checkout);
      throw error;
    }
  }

  /** Takes up a start that was cut off; refused while it runs in any window. */
  resume(checkout: string, starter: Starter): void {
    if (this.isRunning(checkout)) throw new Error("A chat is being started in this worktree.");
    this.running.set(checkout, starter);
  }

  /** Claims the recorded setup before launch so another recovery cannot launch it again. */
  async runSetup<T>(checkout: string, starter: Starter, project: string, file: string, cwd: string, launch: () => T | Promise<T>): Promise<T> {
    if (this.running.get(checkout) !== starter || this.launching.has(checkout)) throw new Error("this worktree setup is not reserved");
    this.launching.add(checkout);
    try {
      const start = await worktree.readStart(checkout);
      if (!start?.setup || start.setup !== file || start.sourceCwd !== project || start.cwd !== cwd) {
        throw new Error("this worktree has no matching pending setup");
      }
      await worktree.writeStart(checkout, { ...start, setup: undefined });
      try {
        return await launch();
      } catch (error) {
        await worktree.writeStart(checkout, start);
        throw error;
      }
    } finally {
      this.launching.delete(checkout);
    }
  }

  /** Keep a record until both the link and the setup have been taken care of. */
  async end(checkout: string, linked: boolean): Promise<void> {
    try {
      const start = linked ? await worktree.readStart(checkout) : null;
      if (start && !start.setup) await userFs.removeFile(worktree.startRecord(checkout));
    } finally {
      this.running.delete(checkout);
    }
  }

  /** Look in the active root and in roots used by earlier starts. An unavailable old root cannot hide the active one. */
  async list(worktreeRoot: string): Promise<CutOffStart[]> {
    const root = worktree.checkWorktreeRoot(worktreeRoot);
    const found = await this.listRoot(root);
    for (const previous of this.previousRoots()) {
      if (previous !== root) found.push(...await this.listRoot(previous).catch(() => []));
    }
    return found;
  }

  private async listRoot(root: string): Promise<CutOffStart[]> {
    const buckets = await userFs.readdir(root).catch((error: NodeJS.ErrnoException) => {
      if (error.code === "ENOENT") return [];
      throw error;
    });
    const found: CutOffStart[] = [];
    for (const bucket of buckets.map(({ name }) => name).sort()) {
      for (const { name } of await userFs.readdir(path.join(root, bucket)).catch(() => [])) {
        const checkout = path.join(root, bucket, name);
        if (!worktree.isManaged(root, checkout) || this.isRunning(checkout)) continue;
        const start = await worktree.readStart(checkout);
        // Without its `.git` the folder is no checkout yet.
        if (!start || await userFs.present(path.join(checkout, ".git")) === false) continue;
        found.push({ checkout, ...start, owner: await worktree.owner(checkout).catch(() => null), incomplete: await worktree.isIncomplete(checkout) });
      }
    }
    return found;
  }
}
