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
import { devNull, tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { GitError, INTERNAL_IDENTITY, git, gitPatch, printedPath, unfinished } from "./git";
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

const removeEmptyBucket = async (checkout: string) => {
  try {
    const marker = pendingCreation(checkout);
    if (await userFs.present(checkout) === false && await userFs.present(marker) === true) {
      await userFs.removeFile(marker);
    }
    await userFs.removeEmptyFolder(path.dirname(checkout));
  } catch {
    // Not empty, or gone already.
  }
};

const top = async (cwd: string) => userFs.realPath(printedPath(await git(cwd, ["rev-parse", "--show-toplevel"])));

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
    return commit;
  } finally {
    await userFs.removeFile(index);
  }
}

/** `git` with a private index. */
const gitWith = (cwd: string, env: Record<string, string>, args: string[]) => git(cwd, args, undefined, 60_000, env);

/** Check the snapshot's changed paths before any switch or unindexed apply. */
async function checkSnapshotApplicable(from: string, to: string, snapshotSha: string): Promise<void> {
  const base = `${snapshotSha}^`;
  const raw = await gitPatch(from, ["diff", "--raw", "-z", "--no-renames", "--ignore-submodules=none", base, snapshotSha, "--"]);
  const fields = raw.toString("latin1").split("\0");
  const paths: string[] = [];
  for (let i = 0; i + 1 < fields.length; i += 2) {
    const name = fields[i + 1];
    if (fields[i].slice(1).split(" ", 2).includes("160000")) {
      throw new GitError(`Submodule ${JSON.stringify(Buffer.from(name, "latin1").toString())} cannot be transferred by a patch. The snapshot was kept.`);
    }
    paths.push(name);
  }
  if (!paths.length) return;
  const input = Buffer.from(paths.join("\0") + "\0", "latin1");
  const attributes = async (checkout: string, env: Record<string, string>, options: string[]) => {
    const result = await git(checkout, ["check-attr", ...options, "-z", "--stdin", "filter"], input, 60_000, env, "latin1");
    const values = result.split("\0");
    for (let i = 0; i + 2 < values.length; i += 3) {
      if (values[i + 2] === "lfs") {
        throw new GitError(`Git LFS path ${JSON.stringify(Buffer.from(values[i], "latin1").toString())} cannot be transferred by a patch. The snapshot was kept.`);
      }
    }
  };
  await attributes(to, {}, []);
  const gitDir = printedPath(await git(from, ["rev-parse", "--absolute-git-dir"]));
  const index = path.join(gitDir, `ragon-apply-${crypto.randomUUID()}.index`);
  const env = { GIT_INDEX_FILE: index };
  try {
    for (const tree of [base, snapshotSha]) {
      await gitWith(from, env, ["read-tree", tree]);
      await attributes(from, env, ["--cached"]);
    }
  } finally {
    await userFs.removeFile(index);
  }
}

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
    // The marker must exist before Git can register the worktree and outlive an interrupted population.
    await userFs.writeText(pendingCreation(root), "");
    await git(sourceRoot, ["worktree", "add", "--detach", "--no-checkout", root, headSha]);
  } catch (error) {
    await removeEmptyBucket(root);
    throw new GitError(`cannot create managed worktree: ${(error as Error).message}`);
  }
  let included: string[];
  try {
    const config = printedPath(await git(root, ["rev-parse", "--path-format=absolute", "--git-path", "config.worktree"]));
    await git(root, ["config", "--file", config, "core.worktree", root]);
    await git(root, ["--work-tree=.", "reset", "--hard", "--no-recurse-submodules", headSha]);
    if (options.withChanges && base === "HEAD") {
      const changes = await snapshot(sourceRoot, `source-${path.basename(path.dirname(root))}`);
      if (changes) await applySnapshot(root, changes);
    }
    included = await copyInto(sourceRoot, root, await includedIgnoredFiles(sourceRoot));
    if (options.snapshot) await applySnapshot(root, options.snapshot);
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
  await userFs.removeFile(pendingCreation(root));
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
  const file = path.resolve(checkout, printedPath(await git(checkout, ["rev-parse", "--git-path", OWNER_FILE])));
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
  const file = path.resolve(checkout, printedPath(await git(checkout, ["rev-parse", "--git-path", OWNER_FILE])));
  // One name per bind, not per process: two binds at once (two windows) must not write each other's file.
  const temporary = `${file}.${process.pid}.${crypto.randomUUID()}.tmp`;
  await userFs.writeText(temporary, JSON.stringify({ version: 1, ownerThreadId: threadId }));
  try {
    await userFs.link(temporary, file);
  } catch (error) {
    // No answer says nothing of another thread.
    if (error instanceof userFs.UserFsTimeout) throw error;
    if ((error as NodeJS.ErrnoException).code === "EEXIST" && (await owner(checkout)) === threadId) return;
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
      incomplete: (await userFs.present(pendingCreation(checkout))) !== false,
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

function disappears(place: string, removal: Removal): boolean {
  return removal.paths.some((root) => {
    const rel = path.relative(root, place);
    return rel === "" || (rel !== ".." && !rel.startsWith(`..${path.sep}`) && !path.isAbsolute(rel));
  });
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

async function removeChecked(sourceRoot: string, checkout: string, name: string | null): Promise<string | null> {
  const root = await userFs.realPath(checkout);
  const admin = await userFs.realPath((await git(root, ["rev-parse", "--absolute-git-dir"])).replace(/\r?\n$/, ""));
  const sourceCommon = await commonDir(sourceRoot, historyEnv);
  const backlink = (await userFs.readText(path.join(admin, "gitdir"))).replace(/\r?\n$/, "");
  if (await commonDir(root, historyEnv) !== sourceCommon || !(await userFs.samePath(path.resolve(admin, backlink), path.join(root, ".git")))) {
    throw new GitError("cannot verify the managed worktree's Git directory");
  }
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
    if (await diff("D")) {
      // Only a deletion-only retry at the recorded HEAD may reuse the intact snapshot.
      if (record[1] !== head) throw new GitError("cannot verify the snapshot from the interrupted worktree removal");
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
  const record = head && `${head} ${saved ?? "-"}`;
  if (record && refresh && record !== pending) {
    // Publish a complete record before Git starts deleting. Keep the old record until its replacement is ready.
    const temporary = `${marker}.${crypto.randomUUID()}.tmp`;
    try {
      await userFs.writeText(temporary, record);
      if (pending === null) await userFs.link(temporary, marker);
      else await userFs.replaceFile(temporary, marker);
    } finally {
      await userFs.removeFile(temporary);
    }
  }
  await git(sourceRoot, ["worktree", "remove", "--force", checkout], undefined, 300_000);
  if (process.platform === "win32") await removeJunctionRemnants(root, removal.checkoutLinks);
  await removeEmptyBucket(checkout);
  return saved;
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

async function clean(checkout: string): Promise<boolean> {
  return (await git(checkout, ["status", "--porcelain", "--untracked-files=all"])).trim() === "";
}

/** Gitlinks and embedded repositories cannot be carried as files in a hand-off patch. */
async function checkNestedHandoff(checkout: string): Promise<void> {
  const status = await git(checkout, ["status", "--porcelain=v2", "-z", "--no-renames", "--untracked-files=all", "--ignore-submodules=none"]);
  for (const entry of status.split("\0")) {
    const fields = entry.split(" ");
    const modeEnd = fields[0] === "1" ? 6 : fields[0] === "u" ? 7 : 3;
    const nested = fields.slice(3, modeEnd).includes("160000")
      ? fields.slice(modeEnd + (fields[0] === "u" ? 3 : 2)).join(" ")
      : entry.startsWith("? ") && entry.endsWith("/") ? entry.slice(2, -1) : null;
    if (nested) throw new GitError(`cannot hand off changes in nested Git repository ${nested}`);
  }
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
export async function handOff(direction: "toLocal" | "toWorktree", worktree: string, local: string, worktreeRoot: string, threadId: string): Promise<{ snapshot: string | null; localDetachedAt?: string }> {
  if (typeof local !== "string" || !path.isAbsolute(local)) throw new GitError("the local checkout is named by its absolute path");
  const sourceRoot = await checkManaged(local, worktree, worktreeRoot);
  if (!(await userFs.samePath(await top(local), sourceRoot))) throw new GitError("the local checkout is not the worktree's source");
  local = sourceRoot;
  const [from, to] = direction === "toLocal" ? [worktree, local] : [local, worktree];
  const operation = await unfinished(from);
  if (operation) throw new GitError(`Finish or abort the ${operation} in this project before handing off.`);
  if (!(await clean(to))) {
    throw new GitError(direction === "toLocal"
      ? "the local checkout has uncommitted changes: commit or stash them first"
      : "the worktree has uncommitted changes of its own");
  }
  await checkNestedHandoff(from);
  const saved = await snapshot(from, `${threadId}-${direction}-${Date.now()}`, false, checkStagedVersions);
  if (saved) await checkSnapshotApplicable(from, to, saved);
  const fromHead = (await git(from, ["rev-parse", "HEAD"])).trim();
  const toHead = (await git(to, ["rev-parse", "HEAD"])).trim();
  const branch = await branchOf(from);
  if (direction === "toLocal" && branch) {
    await git(from, ["switch", "--quiet", "--detach"]);
    try {
      await git(to, ["switch", "--quiet", "--no-overwrite-ignore", branch]);
    } catch (error) {
      try {
        await git(from, ["switch", "--quiet", "--no-overwrite-ignore", branch]);
      } catch (rollbackError) {
        throw new GitError(`${error}\nCould not reattach the worktree's branch: ${rollbackError}`);
      }
      throw error;
    }
  } else if (fromHead !== toHead) {
    await git(to, ["switch", "--quiet", "--no-overwrite-ignore", "--detach", fromHead]);
  }
  if (saved) {
    await applySnapshot(to, saved);
    await git(from, ["reset", "--hard", "--quiet"]);
    await git(from, ["clean", "-fdq"]);
  }
  return direction === "toLocal" && !branch && fromHead !== toHead
    ? { snapshot: saved, localDetachedAt: fromHead }
    : { snapshot: saved };
}
