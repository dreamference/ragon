// Managed worktrees and hand-off (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §2.6). The Codex
// app keeps a chat's worktree under `$CODEX_HOME/worktrees/<4 hex>/<repository>`, detached, with
// the owning thread in `codex-thread.json` beside the worktree's git metadata; the `codex-worktree`
// crate (codex-rs/worktree, pinned) writes the same contract for the TUI. Until `ragon worktree`
// exposes that crate (§1.5, which needs Rust), this module follows its steps exactly with `git`
// from the main process, so the TUI's `/worktree` and the app agree on every directory:
// `worktree add --detach --no-checkout`, `core.worktree` in the worktree's own config, `reset --hard
// --no-recurse-submodules`, the owner record written once. Beyond the crate: the source's
// uncommitted changes applied when asked, `.worktreeinclude` and `AGENTS.override.md` copied, a
// snapshot (a commit kept under refs/ragon/snapshots/) before any removal or hand-off, and the
// hand-off itself. No Electron here.

import crypto from "node:crypto";
import type { Dirent } from "node:fs";
import fsp from "node:fs/promises";
import path from "node:path";

import { GitError, git, gitPatch } from "./git";
import * as userFs from "./userfs";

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
  await fsp.mkdir(root, { recursive: true });
  for (let attempt = 0; attempt < 65536; attempt++) {
    const bucket = path.join(root, crypto.randomUUID().replace(/-/g, "").slice(0, 4));
    try {
      await fsp.mkdir(bucket);
      return path.join(bucket, name);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
    }
  }
  throw new GitError("all managed worktree identifiers are in use");
}

const removeEmptyBucket = async (checkout: string) => {
  try {
    await fsp.rmdir(path.dirname(checkout));
  } catch {
    // Not empty, or gone already.
  }
};

const top = async (cwd: string) => userFs.realPath((await git(cwd, ["rev-parse", "--show-toplevel"])).trim());

/** The ignored files `.worktreeinclude` names (and an ignored `AGENTS.override.md`), relative to the root. */
export async function includedIgnoredFiles(sourceRoot: string): Promise<string[]> {
  const ignored = new Set((await git(sourceRoot, ["ls-files", "-z", "--others", "--ignored", "--exclude-standard"])).split("\0").filter(Boolean));
  const wanted = new Set<string>();
  if (await userFs.exists(path.join(sourceRoot, ".worktreeinclude"))) {
    const listed = await git(sourceRoot, ["ls-files", "-z", "--others", "--ignored", `--exclude-from=${path.join(sourceRoot, ".worktreeinclude")}`]);
    for (const file of listed.split("\0").filter(Boolean)) if (ignored.has(file)) wanted.add(file);
  }
  for (const file of ignored) if (path.basename(file) === "AGENTS.override.md") wanted.add(file);
  return [...wanted].sort().slice(0, 2000);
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

/**
 * A commit of everything in `checkout` that git does not ignore (tracked changes and untracked
 * files), on top of its HEAD, kept under refs/ragon/snapshots/<name>; HEAD, the index and the
 * work tree are left as they were. Null when there is nothing beyond HEAD.
 */
export async function snapshot(checkout: string, name: string): Promise<string | null> {
  const head = (await git(checkout, ["rev-parse", "HEAD"])).trim();
  const gitDir = (await git(checkout, ["rev-parse", "--absolute-git-dir"])).trim();
  const index = path.join(gitDir, `ragon-snapshot-${process.pid}-${Date.now()}.index`);
  const env = { GIT_INDEX_FILE: index };
  try {
    await gitWith(checkout, env, ["read-tree", "HEAD"]);
    await gitWith(checkout, env, ["add", "-A"]);
    const tree = (await gitWith(checkout, env, ["write-tree"])).trim();
    const headTree = (await git(checkout, ["rev-parse", "HEAD^{tree}"])).trim();
    if (tree === headTree) return null;
    const commit = (await git(checkout, ["commit-tree", tree, "-p", head, "-m", `Ragon snapshot of ${checkout}`])).trim();
    await git(checkout, ["update-ref", `${SNAPSHOTS}/${name.replace(/[^A-Za-z0-9._-]/g, "-")}`, commit]);
    return commit;
  } finally {
    await fsp.rm(index, { force: true });
  }
}

/** `git` with a private index. */
const gitWith = (cwd: string, env: Record<string, string>, args: string[]) => git(cwd, args, undefined, 60_000, env);

/** Applies `snapshotSha`'s changes against its parent to `checkout`'s work tree (the index untouched). */
async function applySnapshot(checkout: string, snapshotSha: string): Promise<void> {
  const patch = await gitPatch(checkout, ["diff", "--binary", `${snapshotSha}^`, snapshotSha]);
  if (patch.length) await git(checkout, ["apply", "--binary", "--whitespace=nowarn", "-"], patch);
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
  const base = options.base && /^[\w./@^~-]+$/.test(options.base) && !options.base.startsWith("-") ? options.base : "HEAD";
  const headSha = (await git(sourceRoot, ["rev-parse", "--verify", "--end-of-options", `${base}^{commit}`])).trim();
  const root = await allocate(worktreeRoot, path.basename(sourceRoot));
  try {
    await git(sourceRoot, ["worktree", "add", "--detach", "--no-checkout", root, headSha]);
  } catch (error) {
    await removeEmptyBucket(root);
    throw new GitError(`cannot create managed worktree: ${(error as Error).message}`);
  }
  let included: string[];
  try {
    const config = (await git(root, ["rev-parse", "--path-format=absolute", "--git-path", "config.worktree"])).trim();
    await git(root, ["config", "--file", config, "core.worktree", root]);
    await git(root, ["--work-tree=.", "reset", "--hard", "--no-recurse-submodules", headSha]);
    if (options.withChanges && base === "HEAD") {
      const changes = await snapshot(sourceRoot, `source-${path.basename(path.dirname(root))}`);
      if (changes) await applySnapshot(root, changes);
    }
    included = await copyInto(sourceRoot, root, await includedIgnoredFiles(sourceRoot));
    if (options.permanent) await userFs.writeText(await permanentFile(root), JSON.stringify({ version: 1 }));
  } catch (error) {
    await removeChecked(sourceRoot, root, null).catch(() => {});
    throw new GitError(`cannot populate managed worktree: ${(error as Error).message}`);
  }
  const cwd = path.join(root, relative);
  if (!(await userFs.exists(cwd))) {
    await removeChecked(sourceRoot, root, null).catch(() => {});
    throw new GitError(`the base does not contain the working directory ${relative}`);
  }
  return { root, cwd, sourceRoot, sourceCwd, headSha, branch: null, included };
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

/** The thread a worktree belongs to, from `codex-thread.json` (the crate's `owner`). */
export async function owner(checkout: string): Promise<string | null> {
  const file = path.resolve(checkout, (await git(checkout, ["rev-parse", "--git-path", OWNER_FILE])).trim());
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

/** Binds a worktree to its thread once (the crate's `bind_thread`): the same thread again is a no-op, another is refused. */
export async function bindThread(checkout: string, threadId: string): Promise<void> {
  if (!threadId) throw new GitError("worktree owner thread ID cannot be empty");
  const existing = await owner(checkout);
  if (existing === threadId) return;
  if (existing) throw new GitError(`worktree already belongs to thread ${existing}`);
  const file = path.resolve(checkout, (await git(checkout, ["rev-parse", "--git-path", OWNER_FILE])).trim());
  // One name per bind, not per process: two binds at once (two windows) must not write each other's file.
  const temporary = `${file}.${process.pid}.${crypto.randomUUID()}.tmp`;
  await fsp.writeFile(temporary, JSON.stringify({ version: 1, ownerThreadId: threadId }));
  try {
    await fsp.link(temporary, file);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "EEXIST" && (await owner(checkout)) === threadId) return;
    throw new GitError("worktree was concurrently assigned to another thread");
  } finally {
    await fsp.rm(temporary, { force: true });
  }
}

export interface Listed extends ManagedWorktree {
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
 * Removes a managed worktree of `sourceCwd` after a snapshot of its work (null when it had none);
 * `name` names the snapshot. Anything that is not one of the source's managed worktrees is refused, and so is a permanent one.
 */
export async function remove(sourceCwd: string, checkout: string, worktreeRoot: string, name: string | null): Promise<string | null> {
  const sourceRoot = await checkManaged(sourceCwd, checkout, worktreeRoot);
  const permanent = await isPermanent(checkout);
  if (permanent === "unknown") throw new GitError(`cannot tell whether ${checkout} is a permanent worktree: it is not removed`);
  if (permanent) throw new GitError(`${checkout} is a permanent worktree: it is not removed`);
  return removeChecked(sourceRoot, checkout, name);
}

/** The folders `tree` holds only as another repository's commit id (`-d`: the files, which may be very many, are not listed). */
async function gitlinks(checkout: string, tree: string): Promise<{ folder: string; commit: string }[]> {
  const listed = await git(checkout, ["ls-tree", "-r", "-d", "-z", "--full-tree", tree]);
  return listed.split("\0").filter((line) => line.startsWith("160000 ")).map((line) => ({ folder: line.slice(line.indexOf("\t") + 1), commit: line.split(/[ \t]/)[2] }));
}

/** The commit a worktree was made at: the first line of its own HEAD log. Null when that line is gone (git drops old ones). */
async function madeAt(checkout: string): Promise<string | null> {
  const file = path.resolve(checkout, (await git(checkout, ["rev-parse", "--git-path", "logs/HEAD"])).replace(/\r?\n$/, ""));
  const first = await userFs.readText(file).catch(() => "");
  return /^0+ ([0-9a-f]{40,64}) /.exec(first)?.[1] ?? null;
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
    if ((await userFs.present(place)) === false) return "other";
    throw new GitError(`cannot read ${place}: the worktree is not removed`);
  }
  if (stat.isSymbolicLink()) return "link";
  return stat.isDirectory() ? "dir" : "other";
}

/**
 * The objects named by the tags a clone brought from its remote; empty unless git's own files prove it (tracker #4773). The
 * proof does not use the HEAD log, which expires and can be off. A clone writes its tags to packed-refs and their commits to
 * a pack, then names its remote's HEAD; a tag made here is a file of its own and its commit a loose object, until git packs
 * them. So any trace of packing here (objects/info/packs, a branch or a later change in packed-refs, a commit in no pack)
 * leaves nothing proven, and a commit only a tag names then keeps the worktree: after `git gc`, for a tag fetched later, once
 * a tag the clone brought is deleted, for a clone of a plain path (loose objects), without the remote's HEAD (a single other
 * branch) and with reftable. Not seen: `git repack -n` and `git pack-refs` by hand in a clone with no branch of its own,
 * followed by `git remote set-head`; that leaves the files of a fresh clone.
 */
async function broughtTags(dir: string, env: Record<string, string>): Promise<string[]> {
  const common = path.resolve(dir, (await gitWith(dir, env, ["rev-parse", "--git-common-dir"])).replace(/\r?\n$/, ""));
  if ((await userFs.present(path.join(common, "objects", "info", "packs"))) !== false) return [];
  const file = path.join(common, "packed-refs");
  const packed = await userFs.lstatOrNull(file);
  if (!packed) return [];
  const remotes = path.join(common, "refs", "remotes");
  const heads = await Promise.all((await userFs.readdir(remotes).catch(() => [])).map((remote) => userFs.lstatOrNull(path.join(remotes, remote.name, "HEAD"))));
  const cloned = Math.min(...heads.flatMap((head) => (head ? [head.mtimeMs] : [])));
  if (!Number.isFinite(cloned) || packed.mtimeMs > cloned) return [];
  const refs = (await userFs.readText(file)).split(/\r?\n/).map((line) => /^([0-9a-f]{40,64}) (refs\/.+)$/.exec(line)).filter((ref) => ref !== null);
  if (refs.some((ref) => !/^refs\/(tags|remotes)\//.test(ref[2]))) return [];
  const tags = refs.filter((ref) => ref[2].startsWith("refs/tags/")).map((ref) => ref[1]);
  if (!tags.length) return [];
  const loose = await git(dir, ["rev-list", "--max-count=1", "--unpacked", "--ignore-missing", "--stdin", "--not", "--remotes"], `${tags.join("\n")}\n`, 60_000, env);
  return loose ? [] : tags;
}

/** Work `nestedWork` found: the repository's folder, and whether only a tag names it. */
interface Nested {
  folder: string;
  tagged?: boolean;
}

/**
 * The first repository (or non-empty uninitialised submodule folder) in `checkout` whose work goes with the folder, null when
 * there is none (tracker #4773). `tree` is the snapshot, or HEAD: it holds a non-ignored repository only as a commit id, and
 * omits ignored folders altogether. A clean submodule HEAD already had, or a clean repository in an ignored folder, is allowed
 * when every commit and stash is on its remote (or in a tag the clone brought, or at `made`, the commit the worktree was made
 * at, for a shallow or tag-only submodule pin). Symbolic links are not followed; an unreadable folder refuses; each repository
 * is asked by itself so `git` blanks the programs its own config names.
 */
async function nestedWork(checkout: string, tree: string | null, made: string | null): Promise<Nested | null> {
  const root = await userFs.realPath(checkout);
  const headLinks = tree ? await gitlinks(root, "HEAD") : [];
  const treeLinks = !tree ? [] : tree === "HEAD" ? headLinks : await gitlinks(root, tree);
  const links = new Set(treeLinks.map((link) => link.folder));
  const known = new Set(headLinks.map((link) => link.folder));
  const fetched = new Map((made ? await gitlinks(root, made) : []).map((link) => [link.folder, link.commit]));
  const search = async (dir: string, rel: string): Promise<Nested | null> => {
    const entries = (await userFs.readdir(dir)).sort((a, b) => a.name.localeCompare(b.name));
    if (rel) {
      const dotGit = entries.find((entry) => isDotGit(entry.name));
      if (dotGit) {
        if ((await entryKind(dir, dotGit)) === "link") return { folder: rel };
        if (links.has(rel) && !known.has(rel)) return { folder: rel };
        const ceiling = { GIT_CEILING_DIRECTORIES: path.dirname(dir) };
        if (await gitWith(dir, ceiling, ["status", "--porcelain", "--untracked-files=normal", "--ignore-submodules=dirty"])) return { folder: rel };
        const pin = known.has(rel) ? fetched.get(rel) : undefined;
        // What is on a remote, came with the clone's own tags, or was checked out by the worktree is not work of this folder.
        const elsewhere = [...(await broughtTags(dir, ceiling)), ...(pin ? [pin] : [])].map((commit) => `^${commit}\n`).join("");
        const only = (...from: string[]) => git(dir, ["rev-list", "--max-count=1", "--ignore-missing", "--stdin", ...from, "--not", "--remotes"], elsewhere, 60_000, ceiling);
        // Branches, the stash and a detached HEAD; then the tags, which get a notice of their own.
        if (await only("HEAD", "--exclude=refs/tags/*", "--all")) return { folder: rel };
        if (await only("--tags")) return { folder: rel, tagged: true };
        const hasHead = Boolean(await gitWith(dir, ceiling, ["rev-parse", "--verify", "--quiet", "HEAD^{tree}"]).catch(() => ""));
        const inner = await nestedWork(dir, hasHead ? "HEAD" : null, null);
        return inner && { ...inner, folder: `${rel}/${inner.folder}` };
      }
      if (links.has(rel) && entries.length > 0) return { folder: rel };
    }
    for (const entry of entries) {
      if (!rel && isDotGit(entry.name)) continue;
      const child = rel ? `${rel}/${entry.name}` : entry.name;
      const kind = await entryKind(dir, entry);
      if (kind === "dir") {
        const found = await search(path.join(dir, entry.name), child);
        if (found) return found;
      } else if (links.has(child)) {
        return { folder: child };
      }
    }
    return null;
  };
  return search(root, "");
}

async function removeChecked(sourceRoot: string, checkout: string, name: string | null): Promise<string | null> {
  let saved: string | null = null;
  // A snapshot that fails keeps the worktree: removing it then would lose the work it was to save.
  if (name && (await userFs.exists(checkout))) {
    saved = await snapshot(checkout, name);
    const nested = await nestedWork(checkout, saved ?? "HEAD", await madeAt(checkout));
    if (nested) {
      throw new GitError(`${checkout} is not removed: ${nested.folder} is a git repository of its own, ` + (nested.tagged
        ? "with commits only a tag names, and git cannot tell whether they came from its remote. Move it out of the worktree, push the commits on a branch, or delete the tag if you do not need them."
        : "with work a snapshot cannot keep. Move it out of the worktree, or commit and push a submodule's changes."));
    }
  }
  try {
    await git(sourceRoot, ["worktree", "remove", "--force", checkout]);
  } catch {
    await git(sourceRoot, ["worktree", "remove", "--force", "--force", checkout]);
  }
  await removeEmptyBucket(checkout);
  return saved;
}

/** A new managed worktree with a snapshot's work in it: what Restore does for a thread whose worktree was removed. */
export async function restore(sourceCwd: string, snapshotSha: string, worktreeRoot: string): Promise<Created> {
  if (!/^[0-9a-f]{7,64}$/.test(snapshotSha)) throw new GitError("not a snapshot");
  const created = await create({ sourceCwd, base: `${snapshotSha}^`, withChanges: false, worktreeRoot });
  await applySnapshot(created.root, snapshotSha);
  return created;
}

/** Turns a worktree's detached HEAD into a branch ("Create branch here"). */
export async function createBranch(checkout: string, name: unknown): Promise<string> {
  if (typeof name !== "string" || !name.trim()) throw new GitError("name the branch");
  await git(checkout, ["check-ref-format", "--branch", name.trim()]);
  await git(checkout, ["switch", "--quiet", "-c", name.trim()]);
  return name.trim();
}

async function clean(checkout: string): Promise<boolean> {
  return (await git(checkout, ["status", "--porcelain", "--untracked-files=all"])).trim() === "";
}

async function branchOf(checkout: string): Promise<string | null> {
  try {
    return (await git(checkout, ["symbolic-ref", "--quiet", "--short", "HEAD"])).trim() || null;
  } catch {
    return null;
  }
}

/**
 * Hand-off (§2.6): moves a thread's work between its worktree and the local checkout. The side the
 * work leaves is snapshotted first, then cleaned (ignored files stay); the side it reaches must be
 * clean. A branch moves with the work: the worktree lets go of it before the local checkout takes
 * it (git checks a branch out in one place only); a detached worktree's commit is checked out
 * detached in the local checkout when it differs from the local HEAD.
 */
export async function handOff(direction: "toLocal" | "toWorktree", worktree: string, local: string, worktreeRoot: string, threadId: string): Promise<{ snapshot: string | null }> {
  if (typeof local !== "string" || !path.isAbsolute(local)) throw new GitError("the local checkout is named by its absolute path");
  const sourceRoot = await checkManaged(local, worktree, worktreeRoot);
  if (!(await userFs.samePath(await top(local), sourceRoot))) throw new GitError("the local checkout is not the worktree's source");
  local = sourceRoot;
  const [from, to] = direction === "toLocal" ? [worktree, local] : [local, worktree];
  if (!(await clean(to))) {
    throw new GitError(direction === "toLocal"
      ? "the local checkout has uncommitted changes: commit or stash them first"
      : "the worktree has uncommitted changes of its own");
  }
  const saved = await snapshot(from, `${threadId}-${direction}-${Date.now()}`);
  const fromHead = (await git(from, ["rev-parse", "HEAD"])).trim();
  const toHead = (await git(to, ["rev-parse", "HEAD"])).trim();
  const branch = await branchOf(from);
  if (direction === "toLocal" && branch) {
    await git(from, ["switch", "--quiet", "--detach"]);
    await git(to, ["switch", "--quiet", branch]);
  } else if (fromHead !== toHead) {
    await git(to, ["switch", "--quiet", "--detach", fromHead]);
  }
  if (saved) {
    await applySnapshot(to, saved);
    await git(from, ["reset", "--hard", "--quiet"]);
    await git(from, ["clean", "-fdq"]);
  }
  return { snapshot: saved };
}
