// Managed worktrees and hand-off (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §2.6). The Codex
// app keeps a chat's worktree under `$CODEX_HOME/worktrees/<4 hex>/<repository>`, detached, with
// the owning thread in `codex-thread.json` beside the worktree's git metadata; the `codex-worktree`
// crate (codex-rs/worktree, pinned) writes the same contract for the TUI. Until `ragon worktree`
// exposes that crate (§1.5, which needs Rust), this module follows its steps exactly with `git`
// from the main process, so the TUI's `/worktree` and the app agree on every directory:
// `worktree add --detach --no-checkout`, `core.worktree` in the worktree's own config, `reset --hard
// --no-recurse-submodules`, the owner record written once. Beyond the crate: the source's
// uncommitted changes applied when asked, `.worktreeinclude` and `AGENTS.override.md` copied, a
// snapshot (a commit kept under refs/ragon/snapshots/) before removal, and the
// hand-off itself. No Electron here.

import fs from "node:fs/promises";
import { isUtf8 } from "node:buffer";
import { checkFolder, copyFiles, flushDirectory, planCopy } from "./handoff-copy";
import crypto from "node:crypto";
import type { Dirent } from "node:fs";
import fsp from "node:fs/promises";
import { devNull, tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { replaceFile } from "./durable";
import { GitError, INTERNAL_IDENTITY, git, gitPatch, printedPath, unfinished } from "./git";
import * as userFs from "./userfs";
import { turnRunningIn } from "./worktree-use";

export interface ManagedWorktree {
  root: string;
  cwd: string;
  sourceRoot: string;
  sourceCwd: string;
  headSha: string;
  branch: string | null;
}

const OWNER_FILE = "codex-thread.json";
/** Beside a permanent worktree's owner record: the clean-up leaves the checkout alone, whatever the preferences hold (tracker #4000). */
const PERMANENT_FILE = "ragon-permanent.json";
const SNAPSHOTS = "refs/ragon/snapshots";

/** The default worktree root, `$CODEX_HOME/worktrees` (the crate's `WorktreeSettings` default). */
export function defaultRoot(codexHome: string): string {
  return path.join(codexHome, "worktrees");
}

/** A worktree root from settings: absolute or refused, as the crate requires. */
export function checkWorktreeRoot(root: unknown): string {
  if (typeof root !== "string" || !path.isAbsolute(root)) throw new GitError("the worktree root must be an absolute path");
  return path.resolve(root);
}

/** Whether `checkout` has the managed shape `<root>/<4 hex>/<name>` (the crate's `is_managed_root`). */
export function isManaged(root: string, checkout: string): boolean {
  const relative = path.relative(root, checkout);
  const parts = relative.split(path.sep);
  return parts.length === 2 && /^[0-9a-f]{4}$/.test(parts[0]) && parts[1] !== "" && !relative.startsWith("..");
}

/** A new bucket under `root` for `name`: the crate's `allocate_worktree_root`. */
async function allocate(root: string, name: string): Promise<string> {
  await userFs.mkdir(root);
  for (let attempt = 0; attempt < 65536; attempt++) {
    const bucket = path.join(root, crypto.randomUUID().replace(/-/g, "").slice(0, 4));
    try {
      await userFs.mkdirNew(bucket);
      return path.join(bucket, name);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
    }
  }
  throw new GitError("all managed worktree identifiers are in use");
}

const pendingCreation = (checkout: string) => path.join(path.dirname(checkout), `.${path.basename(checkout)}.pending`);

export const isIncomplete = async (checkout: string): Promise<boolean> => (await userFs.present(pendingCreation(checkout))) !== false;

/** Beside a checkout made for a new chat, from before Git makes it until the chat's link is saved and setup has been launched (worktree-start.ts, tracker #6463). */
export const startRecord = (checkout: string) => path.join(path.dirname(checkout), `.${path.basename(checkout)}.start`);

export interface StartRecord {
  cwd: string;
  source: string;
  sourceCwd: string;
  /** The selected environment file, only while its setup is pending. */
  setup?: string;
}

export function writeStart(checkout: string, start: StartRecord): Promise<void> {
  return replaceFile(startRecord(checkout), JSON.stringify({ version: 1, ...start }));
}

/** What the checkout was made for, while there is work left to recover. */
export async function readStart(checkout: string): Promise<StartRecord | null> {
  const text = await userFs.readText(startRecord(checkout)).catch((error: NodeJS.ErrnoException) => {
    if (error.code === "ENOENT") return null;
    throw error;
  });
  if (text === null) return null;
  try {
    const { version, cwd, source, sourceCwd, setup } = JSON.parse(text);
    if (version === 1 && [cwd, source, sourceCwd].every((place) => typeof place === "string")) {
      return { cwd, source, sourceCwd, ...(typeof setup === "string" && setup ? { setup } : {}) };
    }
  } catch {
    // The app was closed while it wrote the record: Git had not made the checkout yet.
  }
  return null;
}

const removeEmptyBucket = async (checkout: string) => {
  try {
    for (const marker of [pendingCreation(checkout), startRecord(checkout)]) {
      if (await userFs.present(checkout) === false && await userFs.present(marker) === true) {
        await userFs.removeFile(marker);
      }
    }
    await userFs.removeEmptyFolder(path.dirname(checkout));
  } catch {
    // Not empty, or gone already.
  }
};

const top = async (cwd: string) => userFs.realPath(printedPath(await git(cwd, ["rev-parse", "--show-toplevel"])));

/** Untracked files an exclude source matches, as latin1 names. Nothing here is shown, so a large build folder may exceed MAX_OUTPUT (#6717). */
const ignoredNames = async (root: string, exclude: string) =>
  (await git(root, ["ls-files", "-z", "--others", "--ignored", exclude], undefined, 60_000, {}, "latin1", undefined, false, Infinity)).split("\0").filter(Boolean);

/** The ignored files `.worktreeinclude` names (and an ignored `AGENTS.override.md`), relative to the root. */
export async function includedIgnoredFiles(sourceRoot: string, forHandoff = false): Promise<string[]> {
  const ignored = new Set(await ignoredNames(sourceRoot, "--exclude-standard"));
  const wanted = new Set<string>();
  const include = path.join(sourceRoot, ".worktreeinclude");
  if (forHandoff && (await userFs.lstatOrNull(include))?.isSymbolicLink()) throw new GitError("Unsupported handoff file: .worktreeinclude");
  if (await userFs.exists(include)) {
    const listed = await ignoredNames(sourceRoot, `--exclude-from=${include}`);
    for (const file of listed) if (ignored.has(file)) wanted.add(file);
  }
  if (forHandoff && ignored.has(".worktreeinclude")) wanted.add(".worktreeinclude");
  for (const file of ignored) if (path.basename(file) === "AGENTS.override.md") wanted.add(file);
  return [...wanted].sort().slice(0, forHandoff ? undefined : 2000).map(name => {
    const raw = Buffer.from(name, "latin1");
    if (forHandoff && !isUtf8(raw)) throw new GitError("Hand off requires UTF-8 file names.");
    return raw.toString();
  });
}

/** Copies files into a new checkout: never a symlink, never over a file that is there. */
export async function copyInto(sourceRoot: string, checkout: string, files: string[]): Promise<string[]> {
  const copied: string[] = [];
  for (const file of files) {
    const from = path.join(sourceRoot, file);
    const to = path.join(checkout, file);
    const stat = await userFs.lstatOrNull(from);
    if (!stat || !stat.isFile() || stat.isSymbolicLink() || (await userFs.exists(to))) continue;
    await userFs.mkdir(path.dirname(to));
    await userFs.copyFile(from, to);
    copied.push(file);
  }
  return copied;
}

/** Refuse when a path's index entry is preserved by neither the base nor the prepared work tree. */
async function checkStagedVersions(checkout: string, head: string, tree: string, operation = "handing off"): Promise<void> {
  const changedPaths = async (against: string) => {
    const bytes = await gitPatch(checkout, ["diff", "--cached", "--name-only", "--no-renames", "--ignore-submodules=none", "-z", against, "--"]);
    // Keep path bytes distinct even for names outside UTF-8.
    return bytes.toString("latin1").split("\0").filter(Boolean);
  };
  const staged = await changedPaths(head);
  if (!staged.length) return;
  const missing = new Set(await changedPaths(tree));
  const lost = staged.filter((name) => missing.has(name));
  if (lost.length) {
    const names = lost.slice(0, 3).map((name) => JSON.stringify(Buffer.from(name, "latin1").toString())).join(", ");
    throw new GitError(`Commit the staged changes before ${operation}. Only the index has the staged version of ${names}${lost.length > 3 ? " and more files" : ""}.`);
  }
}

/**
 * A commit of everything in `checkout` that git does not ignore (tracked changes and untracked
 * files), on top of its HEAD, kept under refs/ragon/snapshots/<name>; HEAD, the index and the
 * work tree are left as they were. Null when there is nothing beyond HEAD.
 */
export async function snapshot(checkout: string, name: string, preserveExisting = false, checkTree?: typeof checkStagedVersions): Promise<string | null> {
  const head = (await git(checkout, ["rev-parse", "HEAD"])).trim();
  const gitDir = printedPath(await git(checkout, ["rev-parse", "--absolute-git-dir"]));
  const index = path.join(gitDir, `ragon-snapshot-${process.pid}-${Date.now()}.index`);
  const env = { GIT_INDEX_FILE: index };
  try {
    await gitWith(checkout, env, ["read-tree", "HEAD"]);
    await gitWith(checkout, env, ["add", "-A"]);
    const tree = (await gitWith(checkout, env, ["write-tree"])).trim();
    await checkTree?.(checkout, head, tree);
    const headTree = (await git(checkout, ["rev-parse", "HEAD^{tree}"])).trim();
    if (tree === headTree) return null;
    const commit = (await gitWith(checkout, INTERNAL_IDENTITY, ["commit-tree", tree, "-p", head, "-m", `Ragon snapshot of ${checkout}`])).trim();
    await keepSnapshot(checkout, name, commit, preserveExisting);
    return commit;
  } finally {
    await userFs.removeFile(index);
  }
}

/** A snapshot of `tree` on top of `head`, with the files that only `recorded` has: an interrupted removal may have taken them. */
async function snapshotWithMissing(checkout: string, name: string, head: string, tree: string, recorded: string): Promise<string> {
  const scratch = await fsp.mkdtemp(path.join(tmpdir(), "ragon-snapshot-"));
  const patch = path.join(scratch, "missing.patch");
  const env = { GIT_INDEX_FILE: path.join(scratch, "index") };
  try {
    await gitWith(checkout, env, ["read-tree", tree]);
    await git(checkout, ["diff", "--binary", "--no-renames", "--ignore-submodules=none", "--diff-filter=A", `--output=${patch}`, tree, recorded, "--"]);
    await gitWith(checkout, env, ["apply", "--cached", "--binary", "--whitespace=nowarn", "--", patch]);
    const union = (await gitWith(checkout, env, ["write-tree"])).trim();
    await checkStagedVersions(checkout, head, union, "removing the worktree");
    const commit = (await gitWith(checkout, INTERNAL_IDENTITY, ["commit-tree", union, "-p", head, "-m", `Ragon snapshot of ${checkout}`])).trim();
    await keepSnapshot(checkout, name, commit, true);
    return commit;
  } finally {
    await fsp.rm(scratch, { recursive: true, force: true });
  }
}

async function keepSnapshot(checkout: string, name: string, commit: string, preserveExisting: boolean): Promise<void> {
  const ref = `${SNAPSHOTS}/${name.replace(/[^A-Za-z0-9._-]/g, "-")}`;
  if (preserveExisting) {
    // An empty old value makes creation atomic even across concurrent removals.
    try {
      await git(checkout, ["update-ref", "--no-deref", ref, commit, ""]);
    } catch (error) {
      // Only an occupied name permits a fresh snapshot under a different ref.
      await git(checkout, ["show-ref", "--verify", ref]).catch(() => { throw error; });
      await git(checkout, ["update-ref", "--no-deref", `${ref}-${crypto.randomUUID()}`, commit, ""]);
    }
  } else {
    await git(checkout, ["update-ref", ref, commit]);
  }
}

/** `git` with more in its environment: a private index, or who commits. */
const gitWith = (cwd: string, env: Record<string, string>, args: string[]) => git(cwd, args, undefined, 60_000, env);

/** Applies `snapshotSha`'s changes against its parent to `checkout`'s work tree (the index untouched). */
async function applySnapshot(checkout: string, snapshotSha: string): Promise<void> {
  const scratch = await fsp.mkdtemp(path.join(tmpdir(), "ragon-snapshot-"));
  const patch = path.join(scratch, "snapshot.patch");
  try {
    await git(checkout, ["diff", "--binary", `--output=${patch}`, `${snapshotSha}^`, snapshotSha]);
    if ((await fsp.stat(patch)).size) {
      await git(checkout, ["apply", "--binary", "--whitespace=nowarn", "--", patch]);
    }
  } finally {
    await fsp.rm(scratch, { recursive: true, force: true });
  }
}

export interface CreateOptions {
  sourceCwd: string;
  /** The commit to start from: a branch or sha; null for the source's HEAD. */
  base: string | null;
  /** Apply the source's uncommitted changes (only with the current HEAD as the base). */
  withChanges: boolean;
  worktreeRoot: string;
  /** Kept until the user removes it themselves: marked as such on disk before anyone hears of it. */
  permanent?: boolean;
  /** A snapshot whose work goes in on top; the checkout is listed as incomplete until it is in. */
  snapshot?: string;
  /** For a new chat in `folder`: recorded beside the checkout, whose place `reserved` is told first. */
  start?: { folder: string; setup?: string; reserved: (checkout: string) => void };
}

export interface Created extends ManagedWorktree {
  /** Ignored files copied in by `.worktreeinclude`. */
  included: string[];
}

/** Creates a managed worktree: the crate's `WorktreeManager::create`, then the extras above. */
export async function create(options: CreateOptions): Promise<Created> {
  const worktreeRoot = checkWorktreeRoot(options.worktreeRoot);
  if (!path.isAbsolute(options.sourceCwd)) throw new GitError("the project folder must be an absolute path");
  const sourceCwd = await userFs.realPath(options.sourceCwd);
  const sourceRoot = await top(sourceCwd);
  const relative = path.relative(sourceRoot, sourceCwd);
  if (relative.startsWith("..")) throw new GitError("the working directory is outside the repository root");
  const base = options.base && !options.base.startsWith("-") ? options.base : "HEAD";
  const headSha = (await git(sourceRoot, ["rev-parse", "--verify", "--end-of-options", `${base}^{commit}`])).trim();
  const root = await allocate(worktreeRoot, path.basename(sourceRoot));
  try {
    if (options.start) {
      options.start.reserved(root);
      await writeStart(root, { cwd: path.join(root, relative), source: sourceRoot, sourceCwd: options.start.folder, setup: options.start.setup });
    }
    // The marker must exist before Git can register the worktree and outlive an interrupted population.
    await userFs.writeText(pendingCreation(root), "");
    await git(sourceRoot, ["worktree", "add", "--detach", "--no-checkout", root, headSha]);
  } catch (error) {
    await removeEmptyBucket(root);
    throw new GitError(`cannot create managed worktree: ${(error as Error).message}`);
  }
  let included: string[];
  let branch: string | null = null;
  try {
    const config = printedPath(await git(root, ["rev-parse", "--path-format=absolute", "--git-path", "config.worktree"]));
    await git(root, ["config", "--file", config, "core.worktree", root]);
    await git(root, ["--work-tree=.", "reset", "--hard", "--no-recurse-submodules", headSha]);
    if (options.withChanges && base === "HEAD") {
      const changes = await snapshot(sourceRoot, `source-${path.basename(path.dirname(root))}`);
      if (changes) await applySnapshot(root, changes);
    }
    included = await copyInto(sourceRoot, root, await includedIgnoredFiles(sourceRoot));
    if (options.snapshot) branch = await restoreSnapshot(root, options.snapshot, headSha);
    if (options.permanent) await userFs.writeText(await permanentFile(root), JSON.stringify({ version: 1 }));
  } catch (error) {
    await removeUnpublished(sourceRoot, root).catch(() => {});
    throw new GitError(`cannot populate managed worktree: ${(error as Error).message}`);
  }
  const cwd = path.join(root, relative);
  if (!(await userFs.exists(cwd))) {
    await removeUnpublished(sourceRoot, root).catch(() => {});
    throw new GitError(`the base does not contain the working directory ${relative}`);
  }
  await userFs.removeFile(pendingCreation(root));
  return { root, cwd, sourceRoot, sourceCwd, headSha, branch, included };
}

const permanentFile = async (checkout: string) => path.resolve(checkout, (await git(checkout, ["rev-parse", "--git-path", PERMANENT_FILE])).replace(/\r?\n$/, ""));

/** Whether a checkout was made to stay; "unknown" when its mark cannot be looked up, and then it is not removed on a guess (tracker #4357). */
async function isPermanent(checkout: string): Promise<boolean | "unknown"> {
  try {
    return await userFs.present(await permanentFile(checkout));
  } catch {
    return "unknown";
  }
}

const ownerFile = async (checkout: string) => path.resolve(checkout, printedPath(await git(checkout, ["rev-parse", "--git-path", OWNER_FILE])));

/** The thread a worktree belongs to, from `codex-thread.json` (the crate's `owner`). */
export async function owner(checkout: string): Promise<string | null> {
  return readOwner(await ownerFile(checkout));
}

async function readOwner(file: string): Promise<string | null> {
  let record: { version?: unknown; ownerThreadId?: unknown };
  try {
    record = JSON.parse(await userFs.readText(file));
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
    throw new GitError(`invalid worktree owner at ${file}`);
  }
  if (record.version !== 1 || typeof record.ownerThreadId !== "string" || !record.ownerThreadId) throw new GitError(`invalid worktree owner at ${file}`);
  return record.ownerThreadId;
}

/** Binds a worktree to its thread once (the crate's `bind_thread`): the same thread again is a no-op, another is refused, unless the owner is `gone`, a chat the server no longer has. */
export async function bindThread(checkout: string, threadId: string, gone: string | null = null): Promise<void> {
  if (!threadId) throw new GitError("worktree owner thread ID cannot be empty");
  const file = await ownerFile(checkout);
  const existing = await readOwner(file);
  if (existing === threadId) return;
  if (existing) {
    if (existing !== gone) throw new GitError(`worktree already belongs to thread ${existing}`);
    const lockPath = file + ".lock";
    await recoverWorktreeLock(lockPath, "ragon-owner");
    const { lock, marker } = await worktreeLock(lockPath, "ragon-owner");
    let installed = false;
    try {
      const current = await readOwner(file);
      if (current === threadId) return;
      if (current !== gone) throw new GitError("worktree was concurrently assigned to another thread");
      await lock.writeFile(JSON.stringify({ version: 1, ownerThreadId: threadId }));
      await lock.sync();
      await lock.close();
      await fs.rename(lockPath, file);
      installed = true;
    } finally {
      await lock.close();
      if (!installed) await fs.rm(lockPath, { force: true });
      await fs.rm(marker, { force: true });
    }
    return;
  }
  // One name per bind, not per process: two binds at once (two windows) must not write each other's file.
  const temporary = `${file}.${process.pid}.${crypto.randomUUID()}.tmp`;
  await userFs.writeText(temporary, JSON.stringify({ version: 1, ownerThreadId: threadId }));
  try {
    await userFs.link(temporary, file);
  } catch (error) {
    // No answer says nothing of another thread.
    if (error instanceof userFs.UserFsTimeout) throw error;
    if ((error as NodeJS.ErrnoException).code === "EEXIST" && (await readOwner(file)) === threadId) return;
    throw new GitError("worktree was concurrently assigned to another thread");
  } finally {
    await userFs.removeFile(temporary);
  }
}

export interface Listed extends ManagedWorktree {
  /** Its creation was interrupted or still runs: files may be missing. */
  incomplete: boolean;
  owner: string | null;
  /** When the checkout last changed, for the cleanup's "keep the most recent". */
  modified: number;
  /** Made to stay ("New permanent worktree"), or not known not to be: never removed. */
  permanent: boolean;
}

/**
 * `git worktree list --porcelain` with NUL separators. Git older than 2.36 (the stock Apple Git on macOS 12) has no `-z`
 * for it: that git answers "unknown switch", and its newline form is turned into the same NUL form (a path holding a
 * newline cannot be told apart there, which that git cannot list in any way).
 */
async function porcelainList(sourceRoot: string): Promise<string> {
  try {
    return await git(sourceRoot, ["worktree", "list", "--porcelain", "-z"]);
  } catch (error) {
    if (!/unknown switch|unknown option|usage:/i.test((error as Error).message)) throw error;
    return (await git(sourceRoot, ["worktree", "list", "--porcelain"])).replace(/\r?\n/g, "\0");
  }
}

/** The source repository's managed worktrees under `worktreeRoot` (the crate's `list`). */
export async function list(sourceCwd: string, worktreeRoot: string): Promise<Listed[]> {
  const sourceRoot = await top(sourceCwd);
  // Compared as the file system has them: git lists long names, and the root may be an 8.3 short name on Windows.
  const rootDir = await userFs.resolvedPath(checkWorktreeRoot(worktreeRoot));
  const text = await porcelainList(sourceRoot);
  const found: Listed[] = [];
  for (const record of text.split("\0\0")) {
    const fields = record.split("\0").filter(Boolean);
    const listed = fields.find((field) => field.startsWith("worktree "))?.slice(9);
    if (!listed || !(await userFs.exists(listed))) continue;
    const checkout = await userFs.realPath(listed);
    if (!isManaged(rootDir, checkout)) continue;
    const head = fields.find((field) => field.startsWith("HEAD "))?.slice(5) ?? "";
    const branch = fields.find((field) => field.startsWith("branch "))?.slice(7).replace(/^refs\/heads\//, "") ?? null;
    found.push({
      root: checkout, cwd: checkout, sourceRoot, sourceCwd: sourceRoot, headSha: head, branch,
      owner: await owner(checkout).catch(() => null), modified: (await userFs.statOrNull(checkout))?.mtimeMs ?? 0,
      permanent: (await isPermanent(checkout)) !== false,
      incomplete: await isIncomplete(checkout),
    });
  }
  return found.sort((a, b) => a.root.localeCompare(b.root));
}

/** Checks that `checkout` is one of `sourceCwd`'s managed worktrees under `worktreeRoot`, and returns the source's root. */
export async function checkManaged(sourceCwd: string, checkout: unknown, worktreeRoot: string): Promise<string> {
  if (typeof checkout !== "string" || !isManaged(await userFs.resolvedPath(checkWorktreeRoot(worktreeRoot)), await userFs.resolvedPath(checkout))) throw new GitError("not a managed worktree");
  const listed = await list(sourceCwd, worktreeRoot);
  const wanted = await userFs.pathKey(checkout);
  let match: Listed | undefined;
  for (const entry of listed) if ((await userFs.pathKey(entry.root)) === wanted) match = entry;
  if (!match) throw new GitError(`${checkout} is not a worktree of ${sourceCwd}`);
  return match.sourceRoot;
}

/**
 * Removes a managed worktree of `sourceCwd` after a snapshot of its work, or of its clean HEAD when named (else null);
 * `name` names the snapshot. Anything that is not one of the source's managed worktrees is refused, and so is a permanent one,
 * and one in which a session of the agent home `home` has a turn running, or in which that cannot be told (tracker #5155).
 */
export async function remove(sourceCwd: string, checkout: string, worktreeRoot: string, name: string | null, home: string | null): Promise<string | null> {
  const sourceRoot = await checkManaged(sourceCwd, checkout, worktreeRoot);
  const permanent = await isPermanent(checkout);
  if (permanent === "unknown") throw new GitError(`cannot tell whether ${checkout} is a permanent worktree: it is not removed`);
  if (permanent) throw new GitError(`${checkout} is a permanent worktree: it is not removed`);
  checkout = await userFs.realPath(checkout);
  await requireIdle(home, checkout);
  // Until the files are gone no other Git process can stage anything: the index that is checked is the one that goes.
  const { admin, sourceCommon } = await managedDirectories(sourceRoot, checkout);
  const unlock = await lockIndex(checkout, admin);
  try {
    return await removeLocked(sourceRoot, checkout, admin, sourceCommon, name, home);
  } finally {
    await unlock();
  }
}

/** Takes Git's own lock on the checkout's index, and answers how to give it back. */
async function lockIndex(checkout: string, admin: string): Promise<() => Promise<void>> {
  const lockPath = path.join(admin, "index.lock");
  await recoverWorktreeLock(lockPath, "ragon-index", checkout);
  const { lock, marker } = await worktreeLock(lockPath, "ragon-index").catch((error: NodeJS.ErrnoException) => {
    if (error.code !== "EEXIST") throw error;
    throw new GitError(`Another Git process is changing what is staged in ${checkout}: it is not removed. Try again when it is done. If none is running, delete ${lockPath}.`);
  });
  // Windows does not delete an open file.
  await lock.close();
  return async () => {
    // With the checkout removed, the same path can be another worktree's already.
    const own = await fs.lstat(marker, { bigint: true }).catch(() => null);
    const held = own && await fs.lstat(lockPath, { bigint: true }).catch(() => null);
    if (held && held.ino === own.ino && held.dev === own.dev) await fs.rm(lockPath, { force: true }).catch(() => {});
    await fs.rm(marker, { force: true }).catch(() => {});
  };
}

async function removeLocked(sourceRoot: string, checkout: string, admin: string, sourceCommon: string, name: string | null, home: string | null): Promise<string | null> {
  const before = await checkoutEntries(checkout);
  const { saved, links, beginDeletion } = await saveAndCheck(sourceRoot, checkout, name ?? `removal-${crypto.randomUUID()}`, name !== null);

  // Take the checkout off its published path before the final checks. A turn opening that path
  // can no longer reach these files. The contents and Git registration are recoverable until removal.
  const holding = await fsp.mkdtemp(path.join(path.dirname(checkout), ".ragon-remove-"));
  const aside = path.join(holding, path.basename(checkout));
  let moved = false;
  let repairAttempted = false;
  try {
    await fsp.rename(checkout, aside);
    moved = true;
    await requireIdle(home, checkout);
    const after = await checkoutEntries(aside);
    if (after.size !== before.size || [...after].some(([file, stat]) => before.get(file) !== stat)) {
      throw new GitError(`${checkout} changed during removal. Try again when work has stopped.`);
    }
    // Repair the backlink so Git works on only the directory we moved, never a new entry at the old path.
    repairAttempted = true;
    await git(sourceRoot, ["worktree", "repair", aside]);
    await requireIdle(home, checkout);
    await requireIdle(home, aside);
    await beginDeletion();
    // Inside the rollback: what an interrupted deletion leaves goes back to its place, where removing it can be tried again.
    // Those in the Git directory did not move with the checkout, and go with that directory.
    const inCheckout = [...links].filter((link) => isWithin(checkout, link)).map((link) => path.join(aside, path.relative(checkout, link)));
    await deleteLocked(aside, admin, sourceCommon, inCheckout);
  } catch (error) {
    if (moved && (await userFs.present(aside)) !== false) {
      try {
        if ((await userFs.present(checkout)) !== false) throw new Error(`${checkout} is occupied or cannot be checked`);
        await fsp.rename(aside, checkout);
        if (repairAttempted) await git(sourceRoot, ["worktree", "repair", checkout]);
      } catch (restoreError) {
        const keptAt = (await userFs.present(aside)) === false ? checkout : aside;
        throw new GitError(`${(error as Error).message}. The checkout was kept at ${keptAt}; restoring it failed (${(restoreError as Error).message}).`);
      }
    }
    await removeEmptyBucket(aside);
    throw error;
  }

  await removeEmptyBucket(aside);
  await removeEmptyBucket(checkout);
  return saved;
}

async function requireIdle(home: string | null, checkout: string): Promise<void> {
  let busy: string | null;
  try {
    busy = await turnRunningIn(home, checkout);
  } catch (error) {
    throw new GitError(`cannot tell whether a session is working in ${checkout}: it is not removed (${(error as Error).message})`);
  }
  if (busy) throw new GitError(`${checkout} is not removed: thread ${busy} has a turn running there, in a window or a terminal (or ended without saying so)`);
}

/** Record entries including ignored ones and links. Renaming the root changes its own ctime. */
async function checkoutEntries(root: string): Promise<Map<string, string>> {
  const found = new Map<string, string>();
  async function visit(relative: string): Promise<void> {
    const folder = path.join(root, relative);
    for (const entry of await userFs.readdir(folder)) {
      const file = path.join(relative, entry.name);
      const place = path.join(root, file);
      const stat = await userFs.lstatOrNull(place);
      if (!stat) throw new GitError(`cannot read ${place}: the worktree is not removed`);
      found.set(file, [stat.dev, stat.ino, stat.mode, stat.size, stat.mtimeMs, stat.ctimeMs].join(":"));
      if (stat.isDirectory() && !stat.isSymbolicLink()) await visit(file);
    }
  }
  await visit("");
  return found;
}

/** The folders `tree` holds only as another repository's commit id (`-d`: the files, which may be very many, are not listed). */
async function gitlinks(checkout: string, tree: string): Promise<Set<string>> {
  const listed = await git(checkout, ["ls-tree", "-r", "-d", "-z", "--full-tree", tree]);
  return new Set(listed.split("\0").filter((line) => line.startsWith("160000 ")).map((line) => line.slice(line.indexOf("\t") + 1)));
}

const isDotGit = (name: string) => name === ".git" || ((process.platform === "win32" || process.platform === "darwin") && name.toLowerCase() === ".git");

/** What a directory entry is, without following symbolic links; refuses when the file system will not say. */
async function entryKind(dir: string, entry: Dirent): Promise<"dir" | "link" | "other"> {
  if (entry.isSymbolicLink()) return "link";
  if (entry.isDirectory()) return "dir";
  if (entry.isFile() || entry.isFIFO() || entry.isSocket() || entry.isCharacterDevice() || entry.isBlockDevice()) return "other";
  const place = path.join(dir, entry.name);
  const stat = await userFs.lstatOrNull(place);
  if (!stat) {
    throw new GitError(`cannot read ${place}: the worktree is not removed`);
  }
  if (stat.isSymbolicLink()) return "link";
  return stat.isDirectory() ? "dir" : "other";
}

/** The checkout and its per-worktree Git directory are removed together. */
interface Removal {
  paths: string[];
  inspected: Set<string>;
  checkoutLinks: Set<string>;
}

const historyEnv = { GIT_NO_REPLACE_OBJECTS: "1", GIT_GRAFT_FILE: devNull, GIT_ALLOW_PROTOCOL: "", GIT_NO_LAZY_FETCH: "1" };

function isWithin(root: string, place: string): boolean {
  const rel = path.relative(root, place);
  return rel === "" || (rel !== ".." && !rel.startsWith(`..${path.sep}`) && !path.isAbsolute(rel));
}

function disappears(place: string, removal: Removal): boolean {
  return removal.paths.some((root) => isWithin(root, place));
}

const commonDir = async (cwd: string, env: Record<string, string>) =>
  userFs.realPath(path.resolve(cwd, (await gitWith(cwd, env, ["rev-parse", "--git-common-dir"])).replace(/\r?\n$/, "")));

/** Older Git enumerates refs/ and HEAD but omits root refs. FETCH_HEAD and MERGE_HEAD can have several records. */
async function rootRefs(dir: string, admin: string, env: Record<string, string>): Promise<string[]> {
  const tips: string[] = [];
  if (await userFs.present(path.join(await commonDir(dir, env), "reftable")) !== false) {
    const refs = await gitWith(dir, env, ["for-each-ref", "--include-root-refs", "--format=%(objectname)"]);
    tips.push(...refs.trim().split("\n").filter(Boolean));
  }
  for (const entry of await userFs.readdir(admin)) {
    const name = entry.name;
    if (name === "HEAD" || !/^[A-Z][A-Z_0-9]*$/.test(name)) continue;
    if (!entry.isFile()) throw new GitError(`cannot verify Git state in ${name}`);
    const value = (await userFs.readText(path.join(admin, name))).trimEnd();
    if (value.startsWith("ref: ")) {
      tips.push((await gitWith(dir, env, ["rev-parse", "--verify", name])).trim());
    } else if (name === "FETCH_HEAD" || name === "MERGE_HEAD") {
      for (const record of value.split("\n").filter(Boolean)) {
        const oid = record.split(/\s/, 1)[0];
        if (!/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(oid)) throw new GitError(`cannot verify ${name}`);
        tips.push(oid);
      }
    } else if (/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(value)) {
      tips.push(value);
    } else if (name.endsWith("_HEAD") || name === "AUTO_MERGE" || name === "MERGE_AUTOSTASH") {
      throw new GitError(`cannot verify ${name}`);
    }
  }
  return tips;
}

/** Direct tips in self-contained storage. A linked ref or an alternate object store can point back into the deletion. */
async function survivingTips(common: string, removal: Removal): Promise<string[]> {
  const storage = new Set(["HEAD", "refs", "packed-refs", "reftable", "objects"]);
  const check = async (dir: string) => {
    for (const entry of await userFs.readdir(dir)) {
      if (dir === common && !storage.has(entry.name)) continue;
      const kind = await entryKind(dir, entry);
      if (kind === "link") throw new GitError("cannot prove that linked Git storage will survive removal");
      if (kind === "dir") await check(path.join(dir, entry.name));
    }
  };
  if (disappears(common, removal) || await userFs.present(path.join(common, "objects", "info", "alternates")) !== false) {
    throw new GitError("cannot prove that the Git object store will survive removal");
  }
  await check(common);
  const env = { ...historyEnv, GIT_DIR: common, GIT_WORK_TREE: common };
  const lines = await gitWith(common, env, ["for-each-ref", "--format=%(symref)%09%(objectname)"]);
  const tips = lines.split("\n").filter((line) => line.startsWith("\t")).map((line) => line.slice(1));
  if ((await gitWith(common, env, ["rev-parse", "--symbolic-full-name", "HEAD"])).trim() === "HEAD") {
    tips.push((await gitWith(common, env, ["rev-parse", "--verify", "HEAD"])).trim());
  }
  return tips;
}

/** Compare independently read histories. Tracking refs and gitlinks in the checkout cannot witness survival. */
async function hasSurvivingHistory(dir: string, gitDir: string, removal: Removal): Promise<boolean> {
  const local = { ...historyEnv, GIT_DIR: gitDir, GIT_WORK_TREE: dir };
  let survivor = await commonDir(dir, local);
  if (disappears(survivor, removal)) {
    const url = (await gitWith(dir, local, ["remote", "get-url", "origin"])).replace(/\r?\n$/, "");
    const location = url.startsWith("file://") ? fileURLToPath(url) : url;
    if (!path.isAbsolute(location)) return false;
    const upstream = await userFs.realPath(location);
    if (disappears(upstream, removal)) return false;
    survivor = await commonDir(upstream, { ...historyEnv, GIT_CEILING_DIRECTORIES: path.dirname(upstream) });
  }
  const tips = await survivingTips(survivor, removal);
  const external = { ...historyEnv, GIT_DIR: survivor, GIT_WORK_TREE: survivor };
  // show-ref reports broken ref targets as errors; rev-list alone can skip them.
  await gitWith(dir, local, ["show-ref", "--head", "--hash"]);
  const roots = await rootRefs(dir, gitDir, local);
  const needed = (await git(dir, ["rev-list", "--all", "HEAD", "--stdin"], roots.map((oid) => oid + "\n").join(""), 60_000, local)).trim().split("\n");
  const kept = new Set((await git(survivor, ["rev-list", "--stdin"], tips.join("\n") + "\n", 60_000, external)).trim().split("\n"));
  return needed.every((oid) => kept.has(oid));
}

/** The first repository with work that would disappear, or a populated uninitialised submodule. */
async function nestedWork(root: string, tree: string | null, removal: Removal): Promise<string | null> {
  const links = tree ? await gitlinks(root, tree) : new Set<string>();
  const known = tree && tree !== "HEAD" ? await gitlinks(root, "HEAD") : links;
  const search = async (dir: string, rel: string): Promise<string | null> => {
    const entries = await userFs.readdir(dir);
    const names = new Set(entries.map((entry) => entry.name));
    if (rel) {
      const dotGit = entries.find((entry) => isDotGit(entry.name));
      const metadata = (names.has("objects") && (names.has("HEAD") || names.has("refs"))) || (names.has("HEAD") && names.has("commondir"));
      if (dotGit || (metadata && !removal.inspected.has(dir))) {
        if (dotGit && (await entryKind(dir, dotGit)) === "link") return rel;
        if (links.has(rel) && !known.has(rel)) return rel;
        const ceiling = { ...historyEnv, GIT_CEILING_DIRECTORIES: path.dirname(dir) };
        const gitDir = dotGit ? await userFs.realPath((await gitWith(dir, ceiling, ["rev-parse", "--absolute-git-dir"])).replace(/\r?\n$/, "")) : dir;
        if (dotGit && await gitWith(dir, ceiling, ["status", "--porcelain", "--untracked-files=normal", "--ignore-submodules=dirty"])) return rel;
        if (!(await hasSurvivingHistory(dir, gitDir, removal).catch(() => false))) return rel;
        removal.inspected.add(gitDir);
        if (dotGit) {
          const inner = await nestedWork(dir, "HEAD", removal);
          return inner ? `${rel}/${inner}` : null;
        }
      } else if (links.has(rel) && entries.length > 0) return rel;
    }
    for (const entry of entries) {
      const child = rel ? `${rel}/${entry.name}` : entry.name;
      const kind = await entryKind(dir, entry);
      if (kind === "link" && process.platform === "win32") removal.checkoutLinks.add(path.join(dir, entry.name));
      if (kind === "dir") {
        const found = await search(path.join(dir, entry.name), child);
        if (found) return found;
      } else if (links.has(child)) return child;
    }
    return null;
  };
  return search(root, "");
}

/** Git for Windows can deregister a worktree while leaving its junctions and their parent directories. */
async function removeJunctionRemnants(dir: string, links: Set<string>): Promise<void> {
  if (await userFs.present(dir) === false) return;
  const stat = await userFs.lstatOrNull(dir);
  if (!stat?.isDirectory() || stat.isSymbolicLink()) throw new GitError(`The removed worktree's folder changed: ${dir}`);
  for (const entry of await userFs.readdir(dir)) {
    const child = path.join(dir, entry.name);
    const kind = await entryKind(dir, entry);
    if (kind === "link" && links.has(child)) await userFs.removeLink(child);
    else if (kind === "dir" && Array.from(links).some((link) => link.startsWith(child + path.sep))) {
      await removeJunctionRemnants(child, links);
    } else throw new GitError(`Git left an unexpected entry in the removed worktree: ${child}`);
  }
  await userFs.removeEmptyFolder(dir);
}

async function managedDirectories(sourceRoot: string, checkout: string) {
  const root = await userFs.realPath(checkout);
  const admin = await userFs.realPath((await git(root, ["rev-parse", "--absolute-git-dir"])).replace(/\r?\n$/, ""));
  const sourceCommon = await commonDir(sourceRoot, historyEnv);
  const backlink = (await userFs.readText(path.join(admin, "gitdir"))).replace(/\r?\n$/, "");
  if (await userFs.samePath(root, sourceRoot) || await commonDir(root, historyEnv) !== sourceCommon || !(await userFs.samePath(path.resolve(admin, backlink), path.join(root, ".git")))) {
    throw new GitError("cannot verify the managed worktree's Git directory");
  }
  return { root, admin, sourceCommon };
}

interface Checked {
  /** The snapshot that holds the checkout's work; null when it had none. */
  saved: string | null;
  /** The checkout's own junctions, which Git for Windows may leave behind. */
  links: Set<string>;
  /** Notes in the Git directory that the files are being deleted, so that a retry can tell deleted from missing work. */
  beginDeletion: () => Promise<void>;
}

/**
 * Snapshots the checkout's work under `name` (null: no snapshot), and refuses when anything else in it would be lost.
 * `recordClean`: a checkout without work gets a record of its HEAD instead.
 */
async function saveAndCheck(sourceRoot: string, checkout: string, name: string | null, recordClean = false): Promise<Checked> {
  const { root, admin, sourceCommon } = await managedDirectories(sourceRoot, checkout);
  // Git refuses a locked worktree with one --force, before removing any files.
  // Leave the interrupted-removal record for attempts that can reach deletion.
  const locked = await userFs.present(path.join(admin, "locked"));
  if (locked === "unknown") throw new GitError(`cannot tell whether ${checkout} is locked: it is not removed`);
  if (locked) throw new GitError(`${checkout} is a locked worktree: it is not removed`);
  const removal: Removal = { paths: [root, admin], inspected: new Set([admin]), checkoutLinks: new Set() };
  const marker = path.join(admin, "ragon-removing");
  const pending = name ? await userFs.readText(marker).catch((error: NodeJS.ErrnoException) => {
    if (error.code === "ENOENT") return null;
    throw error;
  }) : null;
  const head = name ? (await git(root, ["rev-parse", "HEAD"])).trim() : null;
  // A retry checks the staged versions below, against the snapshot it will keep.
  const current = name ? await snapshot(root, name, true, pending === null
    ? (checkout, base, tree) => checkStagedVersions(checkout, base, tree, "removing the worktree")
    : undefined) : null;
  let saved = current;
  let refresh = true;
  if (pending !== null) {
    const record = /^([0-9a-f]{40}|[0-9a-f]{64}) (-|[0-9a-f]{40}|[0-9a-f]{64})$/.exec(pending);
    if (!record) throw new GitError("cannot verify the snapshot from the interrupted worktree removal");
    const recorded = record[2] === "-" ? null : record[2];
    const diff = (filter: string) => git(root, ["diff", "--name-only", "--no-renames", "--ignore-submodules=none",
      `--diff-filter=${filter}`, recorded ?? record[1], current ?? "HEAD", "--"]);
    const missing = await diff("D");
    if (missing && name && head && record[1] !== head) {
      // The work done since is committed. Whether the removal or the user took the files away is not known: keep them too.
      saved = await snapshotWithMissing(root, name, head, current ?? head, recorded ?? record[1]);
    } else if (missing) {
      // Only a deletion-only retry at the recorded HEAD may reuse the intact snapshot.
      // Git may already have removed working files that are still staged and safely in the saved snapshot.
      await checkStagedVersions(root, record[1], recorded ?? record[1], "removing the worktree");
      if (await diff("d")) throw new GitError("the worktree changed after the interrupted removal. Preserve the new work before retrying.");
      saved = recorded;
      refresh = false;
    } else if (head) {
      await checkStagedVersions(root, head, current ?? head, "removing the worktree");
    }
  }
  for (const [dir, tree] of [[root, current ?? "HEAD"], [admin, null]] as const) {
    const nested = await nestedWork(dir, tree, removal);
    if (nested) throw new GitError(`${checkout} is not removed: ${nested} is a git repository of its own, with work a snapshot cannot keep. Move it out of the worktree or preserve its commits elsewhere.`);
  }
  // Compare the linked checkout's private refs and HEAD against tips that survive in the common repository.
  const refs = await survivingTips(sourceCommon, removal);
  await gitWith(root, historyEnv, ["show-ref", "--head", "--hash"]);
  const roots = await rootRefs(root, admin, historyEnv);
  const only = await git(root, ["rev-list", "--max-count=1", "--single-worktree", "--all", "HEAD", "--stdin"],
    [...roots, ...refs.map((oid) => `^${oid}`)].join("\n") + "\n", 60_000, historyEnv);
  if (only) throw new GitError(`${checkout} is not removed: a worktree commit has no surviving ref. Create a branch or tag first.`);
  // Record clean HEAD only after the history check, so the new ref cannot make
  // an otherwise unreferenced commit pass that check.
  if (name && recordClean) saved ??= await snapshotCleanHead(root, name);
  const record = head && `${head} ${saved ?? "-"}`;
  const beginDeletion = async () => {
    if (!record || !refresh || record === pending) return;
    // Publish a complete record before Git starts deleting. Keep the old record until its replacement is ready.
    const temporary = `${marker}.${crypto.randomUUID()}.tmp`;
    try {
      await userFs.writeText(temporary, record);
      if (pending === null) await userFs.link(temporary, marker);
      else await userFs.replaceFile(temporary, marker);
    } finally {
      await userFs.removeFile(temporary);
    }
  };
  return { saved, links: removal.checkoutLinks, beginDeletion };
}

/**
 * Deletes a checkout whose index lock this process holds. `git worktree remove` would delete the Git directory file by
 * file, the lock perhaps before the index, and another process could then stage what goes with it. So Git deletes only
 * the files, and the Git directory leaves Git's list in one step, lock and all.
 */
async function deleteLocked(checkout: string, admin: string, sourceCommon: string, links: string[]): Promise<void> {
  if (!(await userFs.samePath(path.dirname(admin), path.join(sourceCommon, "worktrees")))) throw new GitError(`cannot verify the Git directory of ${checkout}: it is not removed`);
  // Git for Windows leaves junctions. They were listed by their real places: one that is elsewhere now, because a folder
  // on the way was replaced, is not the checkout's. So each one is looked at again right before it goes.
  const look = async (link: string) => {
    const parent = await userFs.realPath(path.dirname(link)).catch(() => null);
    if (parent !== path.dirname(link) || !isWithin(checkout, parent) || !(await userFs.lstatOrNull(link))?.isSymbolicLink()) {
      throw new GitError(`cannot verify that ${link} is a link in the worktree: it is not removed`);
    }
  };
  for (const link of links) await look(link);
  for (const link of links) {
    await look(link);
    await userFs.removeLink(link).catch(async (error: NodeJS.ErrnoException) => {
      // Windows says so of anything that is no folder: a link to a file, which Git deletes itself, or what has just come here.
      if (error.code !== "ENOENT" && error.code !== "ENOTDIR") throw error;
      await look(link);
    });
  }
  const retired = path.join(sourceCommon, `ragon-removed-${crypto.randomUUID()}`);
  // With an index that does not exist every file is an untracked one.
  await git(checkout, ["--work-tree=.", "clean", "-ffdxq"], undefined, 300_000, { GIT_INDEX_FILE: retired });
  const left = (await userFs.readdir(checkout)).find((entry) => entry.name !== ".git");
  if (left) throw new GitError(`Git left an unexpected entry in the removed worktree: ${path.join(checkout, left.name)}`);
  await fsp.rename(admin, retired);
  // The worktree is gone. What cannot be deleted now is only a remnant, and no reason to report a failure.
  await fsp.rm(path.join(checkout, ".git"), { force: true }).catch(() => {});
  await fsp.rmdir(checkout).catch(() => {});
  await fsp.rm(retired, { recursive: true, force: true }).catch(() => {});
  // As Git does after the last worktree; a folder that holds another one stays.
  await fsp.rmdir(path.dirname(admin)).catch(() => {});
}

async function deleteCheckout(sourceRoot: string, checkout: string, links: Set<string>): Promise<void> {
  await git(sourceRoot, ["worktree", "remove", "--force", "--force", checkout], undefined, 300_000);
  if (process.platform === "win32") await removeJunctionRemnants(checkout, links);
}

/** Cleanup for a new checkout that failed before it was handed to a caller. */
async function removeUnpublished(sourceRoot: string, checkout: string): Promise<void> {
  const { links } = await saveAndCheck(sourceRoot, checkout, null);
  await deleteCheckout(sourceRoot, checkout, links);
  await removeEmptyBucket(checkout);
}

const CLEAN_SNAPSHOT = "Ragon clean worktree: ";

async function snapshotCleanHead(checkout: string, name: string): Promise<string> {
  const branch = await git(checkout, ["symbolic-ref", "--quiet", "HEAD"]).then((ref) => ref.trim()).catch((error) => {
    if (error instanceof GitError && error.exitCode === 1) return "detached";
    throw error;
  });
  const head = (await git(checkout, ["rev-parse", "HEAD"])).trim();
  const commit = (await gitWith(checkout, INTERNAL_IDENTITY, ["commit-tree", `${head}^{tree}`, "-p", head, "-m", CLEAN_SNAPSHOT + branch])).trim();
  await keepSnapshot(checkout, name, commit, true);
  return commit;
}

/** Puts a snapshot's work into its new checkout at `headSha`, or a clean one's branch back; returns that branch. */
async function restoreSnapshot(checkout: string, snapshotSha: string, headSha: string): Promise<string | null> {
  const subject = (await git(checkout, ["show", "-s", "--format=%s", snapshotSha])).trim();
  if (!subject.startsWith(CLEAN_SNAPSHOT + "refs/heads/")) {
    await applySnapshot(checkout, snapshotSha);
    return null;
  }
  const ref = subject.slice(CLEAN_SNAPSHOT.length);
  const branch = ref.slice("refs/heads/".length);
  const tip = (await git(checkout, ["rev-parse", "--verify", "--end-of-options", ref])).trim();
  if (tip !== headSha) throw new GitError(`cannot restore ${branch}: its branch tip has moved`);
  await git(checkout, ["switch", "--no-guess", "--", branch]);
  if ((await git(checkout, ["rev-parse", "HEAD"])).trim() !== headSha) {
    throw new GitError(`cannot restore ${branch}: its branch tip has moved`);
  }
  return branch;
}

/** A new managed worktree with a snapshot's work in it: what Restore does for a thread whose worktree was removed. */
export async function restore(sourceCwd: string, snapshotSha: string, worktreeRoot: string): Promise<Created> {
  if (!/^[0-9a-f]{7,64}$/.test(snapshotSha)) throw new GitError("not a snapshot");
  return create({ sourceCwd, base: `${snapshotSha}^`, withChanges: false, worktreeRoot, snapshot: snapshotSha });
}

/** Turns a worktree's detached HEAD into a branch ("Create branch here"). */
export async function createBranch(checkout: string, name: unknown): Promise<string> {
  if (typeof name !== "string" || !name.trim()) throw new GitError("name the branch");
  await git(checkout, ["check-ref-format", "--branch", name.trim()]);
  await git(checkout, ["switch", "--quiet", "-c", name.trim()]);
  return name.trim();
}

export async function ignoredCount(checkout: string) {
  return (await ignoredNames(checkout, "--exclude-standard")).length;
}

type WorktreeLockPrefix = "ragon-index" | "ragon-owner";

// The hard link proves that an interrupted operation still owns the lock file.
async function recoverWorktreeLock(lockPath: string, prefix: WorktreeLockPrefix, checkout?: string) {
  const admin = path.dirname(lockPath);
  const pattern = new RegExp(String.raw`^(${prefix}-(\d+)-[a-f0-9-]+)(?:\.recover-(\d+))?$`);
  for (const file of await fs.readdir(admin)) {
    const match = pattern.exec(file);
    if (!match) continue;
    try { process.kill(Number(match[3] ?? match[2]), 0); continue; }
    catch (error) { if ((error as NodeJS.ErrnoException).code !== "ESRCH") continue; }
    const name = match[1];
    const marker = path.join(admin, name);
    const claim = marker + ".recover-" + process.pid;
    try { await fs.rename(path.join(admin, file), claim); }
    catch (error) { if ((error as NodeJS.ErrnoException).code === "ENOENT") continue; throw error; }
    const old = await fs.lstat(claim, { bigint: true });
    const lock = await fs.lstat(lockPath, { bigint: true }).catch((error: NodeJS.ErrnoException) => {
      if (error.code !== "ENOENT") throw error;
      return null;
    });
    if (old.isFile() && old.ino !== 0n && old.ino === lock?.ino && old.dev === lock.dev) {
      const receipt = marker + ".path";
      if (checkout && await userFs.lstatOrNull(receipt)) {
        const relative = await fs.readFile(receipt, "utf8");
        if (path.basename(relative) !== "." + name || path.isAbsolute(relative) || relative.split(path.sep).some(p => !p || p === ".." || p === "." || p.toLowerCase() === ".git"))
          throw new GitError("Cannot read the interrupted handoff’s temporary path.");
        await checkFolder(checkout, path.dirname(relative) === "." ? "" : path.dirname(relative));
        const temp = path.join(checkout, relative);
        if (await userFs.lstatOrNull(temp)) await fs.rename(temp, marker + ".partial");
      }
      await fs.unlink(lockPath);
    }
    if (checkout) {
      await fs.rm(marker + ".path", { force: true });
      await fs.rm(marker + ".next", { force: true });
    }
    await fs.unlink(claim);
  }
}

async function worktreeLock(lockPath: string, prefix: WorktreeLockPrefix) {
  const marker = path.join(path.dirname(lockPath), `${prefix}-${process.pid}-${crypto.randomUUID()}`);
  const lock = await fs.open(marker, "wx", 0o600);
  try { await fs.link(marker, lockPath); }
  catch (error) { await lock.close(); await fs.unlink(marker); throw error; }
  return { lock, marker };
}

export interface HandoffLink {
  checkout: string;
  cwd: string;
  source: string;
  sourceCwd: string;
  location: "local" | "worktree";
  snapshot: null;
  handedOff: true;
  ignoredLeft: number;
  keptFolder: string | null;
}

export async function handOff(direction: "toLocal" | "toWorktree", worktree: string | null, local: string,
  worktreeRoot: string, threadId: string, publish?: (link: HandoffLink) => unknown, reserveNew?: (checkout: string) => void) {
  if (!path.isAbsolute(local)) throw new GitError("the local checkout is named by its absolute path");
  const sourceCwd = await userFs.realPath(local);
  const source = await top(sourceCwd);
  if (worktree !== null) {
    await checkManaged(source, worktree, worktreeRoot);
    await managedDirectories(source, worktree);
    worktree = await userFs.realPath(worktree);
    for (const [outer, inner] of [[source, worktree], [worktree, source]]) {
      const inside = path.relative(outer, inner);
      if (inside !== ".." && !inside.startsWith(".." + path.sep) && !path.isAbsolute(inside)) {
        throw new GitError("Hand off needs two separate checkout directories.");
      }
    }
  }
  else if (direction !== "toWorktree") throw new GitError("No worktree to hand off from.");
  const from = direction === "toLocal" ? worktree! : source;
  const target = direction === "toLocal" ? source : worktree;
  for (const checkout of new Set([from, target])) {
    if (!checkout) continue;
    const operation = await unfinished(checkout);
    if (operation) throw new GitError(`Finish or abort the ${operation} in this project before handing off.`);
  }
  if (worktree) {
    const bound = await owner(worktree);
    if (bound && bound !== threadId) throw new GitError("The worktree belongs to another chat.");
  }
  if (!worktree) {
    const managedRoot = await userFs.resolvedPath(checkWorktreeRoot(worktreeRoot));
    const relative = path.relative(source, managedRoot);
    if (!relative || (!relative.startsWith(".." + path.sep) && relative !== ".." && !path.isAbsolute(relative))) {
      throw new GitError("Choose a worktree root outside the local checkout.");
    }
  }
  const relative = path.relative(source, sourceCwd);
  if (target) {
    const admin = printedPath(await git(target, ["rev-parse", "--absolute-git-dir"]));
    await recoverWorktreeLock(path.join(admin, "index.lock"), "ragon-index", target);
    await checkFolder(target, relative);
  }
  const included = await includedIgnoredFiles(from, true);
  const ignoredLeft = Math.max(0, await ignoredCount(from) - included.length);
  const plan = await planCopy(from, target, included);
  const fresh = worktree === null;
  const checkout = worktree ?? await allocate(checkWorktreeRoot(worktreeRoot), path.basename(source));
  if (fresh) reserveNew?.(checkout);
  const to = target ?? checkout;
  let registration: string | null = null;
  try {
    if (fresh) {
      await userFs.writeText(pendingCreation(checkout), "");
      const head = (await git(source, ["rev-parse", "HEAD"])).trim();
      await git(source, ["worktree", "add", "--detach", "--no-checkout", checkout, head]);
      registration = (await managedDirectories(source, checkout)).admin;
      await git(checkout, ["config", "--file", path.join(registration, "config.worktree"), "core.worktree", checkout]);
    }
    const destAdmin = registration ?? printedPath(await git(to, ["rev-parse", "--absolute-git-dir"]));
    const destIndex = path.join(destAdmin, "index");
    const prepared = destIndex + "." + crypto.randomUUID();
    const lockPath = destIndex + ".lock";
    const { lock, marker } = await worktreeLock(lockPath, "ragon-index");
    let keptFolder: string | null = null;
    let installed = false;
    try {
      // Only staged object IDs and modes cross over. Cached stat data belongs to its original checkout.
      if (plan.destinationIndex && !(await gitPatch(to, ["ls-files", "--stage", "-z"])).equals(plan.destinationIndex)) {
        throw new GitError("The destination index changed during handoff.");
      }
      const updateIndex = !plan.destinationIndex?.equals(plan.index);
      if (updateIndex) {
        const env = { GIT_INDEX_FILE: prepared };
        await git(to, ["read-tree", "--empty"], undefined, 60_000, env);
        await git(to, ["update-index", "-z", "--index-info"], plan.index, 60_000, env);
        await lock.writeFile(await fs.readFile(prepared));
        await lock.sync();
      }
      keptFolder = await copyFiles(from, to, plan, marker);
      if (!(await gitPatch(from, ["ls-files", "--stage", "-z"])).equals(plan.index)) throw new GitError("The source index changed during handoff.");
      if (relative) {
        await checkFolder(to, relative);
        const cwd = path.join(to, relative);
        await fs.mkdir(cwd, { recursive: true });
        for (let dir = cwd; dir !== to; dir = path.dirname(dir)) await flushDirectory(path.dirname(dir));
      }
      await lock.close();
      if (updateIndex) {
        await fs.rename(lockPath, destIndex);
        installed = true;
      }
    } finally {
      await lock.close();
      if (!installed) await fs.rm(lockPath, { force: true });
      await fs.rm(marker + ".next", { force: true });
      await fs.rm(marker + ".path", { force: true });
      await fs.rm(marker, { force: true });
      await fs.rm(prepared, { force: true });
    }
    await flushDirectory(path.dirname(destIndex));
    if (direction === "toWorktree") await bindThread(checkout, threadId);
    if (registration) {
      for (const file of ["HEAD", "commondir", "gitdir", "config.worktree", OWNER_FILE].map(name => path.join(registration!, name)).concat(path.join(checkout, ".git"))) {
        const handle = await fs.open(file, "r+");
        try { await handle.sync(); } finally { await handle.close(); }
      }
      await userFs.removeFile(pendingCreation(checkout));
      for (const dir of [registration, path.dirname(registration), path.dirname(path.dirname(registration)),
        checkout, path.dirname(checkout), path.dirname(path.dirname(checkout))]) await flushDirectory(dir);
    }
    const link: HandoffLink = { checkout, cwd: path.join(checkout, relative), source, sourceCwd,
      location: direction === "toLocal" ? "local" : "worktree", snapshot: null, handedOff: true, keptFolder, ignoredLeft };
    await publish?.(link);
    return { snapshot: null, link };
  } catch (error) {
    // Unregister only this call's new worktree. Preserve every file, including anything
    // written since creation. Keep the metadata at the same depth so its commondir still resolves.
    if (fresh && !registration && await userFs.lstatOrNull(path.join(checkout, ".git"))) {
      registration = (await managedDirectories(source, checkout)).admin;
    }
    if (registration) {
      const holding = path.join(path.dirname(path.dirname(registration)), "ragon-incomplete-worktrees");
      await fs.mkdir(holding, { recursive: true });
      const kept = path.join(holding, crypto.randomUUID());
      await fs.rename(registration, kept);
      const pointer = path.join(path.dirname(checkout), ".git-" + crypto.randomUUID());
      await fs.writeFile(pointer, `gitdir: ${kept}\n`, { flag: "wx" });
      await fs.rename(pointer, path.join(checkout, ".git"));
      throw new GitError(`${(error as Error).message} The incomplete copy is at ${checkout}.`);
    }
    throw error;
  }
}
