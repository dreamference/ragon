import fs from "node:fs/promises";
import path from "node:path";

import * as userFs from "./userfs";
import * as worktree from "./worktree";

/** A managed worktree made for a new chat whose link was never saved: the start failed, or the app was closed (tracker #6463). */
export interface CutOffStart {
  checkout: string;
  /** The chat's folder in the checkout. */
  cwd: string;
  source: string;
  /** The project folder the chat was started for, as the window names it. */
  sourceCwd: string;
  /** The chat the checkout was given to, when the start came that far. */
  owner: string | null;
  /** The checkout was still being made: files may be missing. */
  incomplete: boolean;
}

/** The window a start belongs to. */
interface Starter { isDestroyed(): boolean }

/** The starts of new chats in new worktrees: each is on disk from before its checkout is made until the chat's link is saved. */
export class WorktreeStarts {
  private readonly running = new Map<string, Starter>();

  private isRunning(checkout: string): boolean {
    return this.running.get(checkout)?.isDestroyed() === false;
  }

  /** Makes the checkout of a new chat in `folder`. The start runs until `end`, or until its window is closed. */
  async create(options: worktree.CreateOptions, folder: string, starter: Starter): Promise<worktree.Created> {
    let checkout: string | null = null;
    const reserved = (place: string) => {
      checkout = place;
      this.running.set(place, starter);
    };
    try {
      return await worktree.create({ ...options, start: { folder, reserved } });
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

  /** The start is over. Once the chat's link is saved, nothing is left to recover. */
  async end(checkout: string, linked: boolean): Promise<void> {
    try {
      if (linked && await worktree.readStart(checkout)) await userFs.removeFile(worktree.startRecord(checkout));
    } finally {
      this.running.delete(checkout);
    }
  }

  /** The checkouts under `worktreeRoot` whose start was cut off. */
  async list(worktreeRoot: string): Promise<CutOffStart[]> {
    const root = worktree.checkWorktreeRoot(worktreeRoot);
    const buckets = await fs.readdir(root).catch((error: NodeJS.ErrnoException) => {
      if (error.code === "ENOENT") return [];
      throw error;
    });
    const found: CutOffStart[] = [];
    for (const bucket of buckets.sort()) {
      for (const name of await fs.readdir(path.join(root, bucket)).catch(() => [] as string[])) {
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
