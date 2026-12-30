import { createHash, randomUUID } from "node:crypto";
import fs from "node:fs/promises";
import path from "node:path";
import zlib from "node:zlib";
import { GitError, git, printedPath } from "./git";
import { parseToml } from "./toml";

const MAX_FILE = 64 * 1024 * 1024;
const OID = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;

// rollout-<time>-<thread id>[_<rollout id>].jsonl[.zst]; a reverted thread has its own rollout id.
const ROLLOUT_NAME = /^rollout-\d{4}-\d\d-\d\dT\d\d-\d\d-\d\d-([0-9a-f-]{36})(?:_([0-9a-f-]{36}))?\.jsonl(?:\.zst)?$/;

type Request = (method: string, params: unknown) => Promise<unknown>;
type Project = { root: string; repository: string; folder: string };
type Transfer = {
  version: 1;
  repository: string;
  folder: string;
  branch: string | null;
  head: string;
  stash: string | null;
  bundle: string | null;
  rollout: string;
};

export async function enabled(home: string | null): Promise<boolean> {
  if (!home) return false;
  try {
    const features = parseToml(await fs.readFile(path.join(home, "config.toml"), "utf8")).features;
    return features !== null && typeof features === "object" && "remote_sessions" in features && features.remote_sessions === true;
  } catch {
    return false;
  }
}

async function requireEnabled(home: string): Promise<void> {
  if (!await enabled(home)) throw new Error("Remote sessions are disabled.");
}

async function project(cwd: string): Promise<Project> {
  const resolved = await fs.realpath(cwd);
  const root = await fs.realpath(printedPath(await git(resolved, ["rev-parse", "--show-toplevel"])));
  // Match the fetch origin without storing its address or any credentials in the handoff.
  const remote = (await git(root, ["config", "--get", "remote.origin.url"])).trim();
  if (!remote) throw new Error("The project must have an origin.");
  let identity = remote;
  if (remote.includes("://")) {
    const url = new URL(remote);
    identity = url.protocol === "file:" ? url.pathname : url.host.toLowerCase() + url.pathname;
  } else {
    const ssh = /^(?:[^@/:]+@)?([^/:]+):(.+)$/.exec(remote);
    if (ssh && !path.isAbsolute(remote)) identity = ssh[1].toLowerCase() + "/" + ssh[2];
  }
  return {
    root,
    repository: createHash("sha256").update(identity.replace(/\/$/, "").replace(/\.git$/, "")).digest("hex"),
    folder: path.relative(root, resolved).split(path.sep).join("/"),
  };
}

/** Git's own answer "none" (exit 1 of a quiet lookup) is none; a git that failed any other way is not an answer. */
async function lookup(root: string, args: string[]): Promise<string | null> {
  const found = await git(root, args).catch((error: unknown) => {
    if (error instanceof GitError && error.exitCode === 1) return "";
    throw error;
  });
  return found.trim() || null;
}

async function commit(root: string, ref: string): Promise<string | null> {
  return lookup(root, ["rev-parse", "--verify", "--quiet", ref + "^{commit}"]);
}

/** What `lstat` says of a file, null when it is certain that there is none; any other failure to look is thrown. */
const present = (file: string) => fs.lstat(file).catch((error: NodeJS.ErrnoException) => {
  if (error.code === "ENOENT" || error.code === "ENOTDIR") return null;
  throw error;
});

/**
 * The Git operation the checkout is in the middle of: `stash push` drops its state, and no bundle carries it.
 * Throws when it cannot be told whether there is one.
 */
export async function unfinished(root: string): Promise<string | null> {
  // Each of these is the checkout's own, a linked worktree's too, so all are in its git folder: git is asked once.
  const folder = path.resolve(root, (await git(root, ["rev-parse", "--absolute-git-dir"])).trim());
  for (const [marker, operation] of [["MERGE_HEAD", "merge"], ["rebase-merge", "rebase"], ["rebase-apply", "rebase"],
    ["CHERRY_PICK_HEAD", "cherry-pick"], ["REVERT_HEAD", "revert"], ["sequencer", "cherry-pick or revert"], ["BISECT_LOG", "bisect"]]) {
    const found = await present(path.join(folder, marker)).catch((error: Error) => {
      throw new Error(`Ragon could not check whether a ${operation} is unfinished in ${root}: ${error.message}`);
    });
    if (found) return operation;
  }
  return null;
}

async function branch(root: string): Promise<string | null> {
  return lookup(root, ["symbolic-ref", "--quiet", "--short", "HEAD"]);
}

/** The commit a chat can be handed off from; throws for a checkout in a state no handoff file carries. */
async function sendable({ root, folder }: Project): Promise<string> {
  const operation = await unfinished(root);
  if (operation) throw new Error(`Finish or abort the ${operation} in this project before handing off.`);
  const head = await commit(root, "HEAD");
  if (!head) throw new Error("Commit the initial project files before handing off.");
  if (folder && (await git(root, ["cat-file", "-t", head + ":" + folder]).catch(() => "")).trim() !== "tree") {
    throw new Error("Commit the project subfolder before handing off.");
  }
  // `S<commit><modified><untracked>` of a submodule's line: what is not in a commit of its own is in no stash here.
  if (/^[12u] \S+ S.(?:M.|.U) /m.test(await git(root, ["status", "--porcelain=v2", "--untracked-files=normal", "--ignore-submodules=none"]))) {
    throw new Error("Save pending changes in submodules before handing off.");
  }
  return head;
}

const status = (root: string) => git(root, ["status", "--porcelain", "--untracked-files=all", "--ignore-submodules=none"]);

async function readFile(file: string, limit = MAX_FILE): Promise<Buffer> {
  const handle = await fs.open(file, "r");
  try {
    const info = await handle.stat();
    if (!info.isFile() || info.size > limit) throw new Error("The handoff file is too large or is not a regular file.");
    const buffer = Buffer.alloc(info.size + 1);
    let offset = 0;
    while (offset < buffer.length) {
      const { bytesRead } = await handle.read(buffer, offset, buffer.length - offset, offset);
      if (!bytesRead) break;
      offset += bytesRead;
    }
    if (offset !== info.size) throw new Error("The handoff file changed while it was read.");
    return buffer.subarray(0, offset);
  } finally {
    await handle.close();
  }
}

async function atomicSave(file: string, transfer: Transfer): Promise<void> {
  const data = JSON.stringify(transfer);
  if (Buffer.byteLength(data) > MAX_FILE) throw new Error("This handoff is larger than 64 MB.");
  const temporary = path.join(path.dirname(file), ".ragon-handoff-" + randomUUID());
  try {
    await fs.writeFile(temporary, data, { mode: 0o600, flag: "wx" });
    await fs.rename(temporary, file);
  } finally {
    await fs.rm(temporary, { force: true });
  }
}

async function result<T>(request: Request, method: string, params: unknown): Promise<T> {
  const reply = (await request(method, params)) as { result?: T; error?: { message?: string } };
  if (reply.result === undefined) throw new Error(reply.error?.message ?? method + " did not return a result.");
  return reply.result;
}

/** In a handoff's own folder while it runs: what to tell the person if the app ends before the handoff does. */
const INTERRUPTED = "interrupted.txt";

let closing = false;

/** The app is quitting: a handoff that fails from now on fails by that, so the next start still tells of it. */
export function appCloses(): void {
  closing = true;
}

/** `mkdtemp`'s name of a handoff's own folder. */
const OWN_FOLDER = /^handoff-[A-Za-z0-9]+$/;

/**
 * What to say about the handoffs the closing app cut off, each until it is dismissed by its `id`. Every other
 * end of a handoff removes its folder. Not to be called while a handoff runs.
 */
export async function interrupted(home: string): Promise<{ id: string; text: string }[]> {
  const told: { id: string; text: string }[] = [];
  for (const name of await fs.readdir(home).catch(() => [] as string[])) {
    if (!OWN_FOLDER.test(name)) continue;
    const text = await fs.readFile(path.join(home, name, INTERRUPTED), "utf8").catch((error: NodeJS.ErrnoException) =>
      // The notice is there but cannot be read: say that a handoff was cut off and where its folder is.
      error.code === "ENOENT" ? "" : `Ragon closed in the middle of a chat handoff, and its notice could not be read. What it left is in ${path.join(home, name)}.`);
    if (text) told.push({ id: name, text });
  }
  return told;
}

/** The person has read that notice: it goes with its folder. Not to be called while a handoff runs. */
export async function dismiss(home: string, id: unknown): Promise<void> {
  if (typeof id !== "string" || !OWN_FOLDER.test(id)) throw new Error("This is not a handoff notice.");
  const folder = path.join(home, id);
  if (await present(path.join(folder, INTERRUPTED))) await fs.rm(folder, { recursive: true, force: true });
}

type Thread = {
  id: string;
  path: string | null;
  cwd: string;
  ephemeral: boolean;
  status: { type: string };
  turns: { id: string; status: string }[];
};

async function stopAndRead(request: Request, threadId: string, source: Project): Promise<Thread> {
  const read = async () => (await result<{ thread: Thread }>(request, "thread/read", { threadId, includeTurns: true })).thread;
  let thread = await read();
  const original = await project(thread.cwd);
  if (source.repository !== original.repository || source.folder !== original.folder) throw new Error("This folder is outside the chat's project.");
  if (thread.ephemeral) throw new Error("This chat has no saved history to hand off.");
  const active = thread.turns.find((turn) => turn.status === "inProgress");
  if (active) {
    await result(request, "turn/interrupt", { threadId, turnId: active.id });
    thread = await read();
  }
  if (thread.status.type === "active" || thread.turns.some((turn) => turn.status === "inProgress")) {
    throw new Error("The turn is still stopping. Try handing off again once it has stopped.");
  }
  // Of this answer too: its history file is the one that is handed off.
  if (thread.ephemeral || !thread.path) throw new Error("This chat has no saved history to hand off.");
  return thread;
}

type Meta = {
  type: "session_meta";
  ordinal?: number;
  payload: Record<string, unknown> & { history_base?: { thread_id: string; end_byte_offset: number } | null };
};

/** The complete lines of a rollout, decompressed; `end` cuts it at a fork's inherited prefix. */
async function lines(file: string, end?: number): Promise<{ meta: Meta; records: string[] }> {
  let data = await readFile(file);
  if (file.endsWith(".zst")) data = zlib.zstdDecompressSync(data, { maxOutputLength: MAX_FILE });
  if (end !== undefined && data.length < end) throw new Error("Part of the chat's earlier history is missing.");
  const all = data.subarray(0, end).toString("utf8").split("\n").slice(0, -1).filter((line) => line.trim());
  const meta = JSON.parse(all[0] ?? "null") as Meta | null;
  if (meta?.type !== "session_meta") throw new Error("The chat history has no session information.");
  return { meta, records: all.slice(1) };
}

async function findRollout(home: string, rolloutId: string): Promise<string> {
  for (const folder of ["sessions", "archived_sessions"]) {
    const root = path.join(home, folder);
    for (const entry of await fs.readdir(root, { recursive: true }).catch(() => [] as string[])) {
      const match = ROLLOUT_NAME.exec(path.basename(entry));
      if (match && (match[2] ?? match[1]) === rolloutId) return path.join(root, entry);
    }
  }
  throw new Error("Part of the chat's earlier history is missing.");
}

/**
 * The chat's history as one self-contained rollout. A paginated fork (every chat imported or forked here)
 * keeps only its own records and points at a prefix of its parent's file, which no other computer has.
 */
async function rollout(home: string, thread: Thread): Promise<string> {
  const sessions = await fs.realpath(path.join(home, "sessions"));
  const file = await fs.realpath(thread.path!).catch(() => fs.realpath(thread.path! + ".zst"));
  const relative = path.relative(sessions, file);
  if (!relative || relative.startsWith(".." + path.sep) || relative === ".." ||
      path.isAbsolute(relative) || ROLLOUT_NAME.exec(path.basename(file))?.[1] !== thread.id) {
    throw new Error("The chat history is outside the local sessions folder.");
  }
  const leaf = await lines(file);
  const { meta } = leaf;
  let records = leaf.records;
  const seen = new Set<string>();
  for (let base = meta.payload.history_base; base;) {
    if (seen.has(base.thread_id)) throw new Error("The chat's earlier history refers to itself.");
    seen.add(base.thread_id);
    const parent = await lines(await findRollout(home, base.thread_id), base.end_byte_offset);
    records = [...parent.records, ...records];
    base = parent.meta.payload.history_base;
  }
  delete meta.payload.history_base;
  delete meta.payload.forked_from_id;
  delete meta.payload.forked_from_ordinal_exclusive;
  delete meta.payload.subagent_history_start_ordinal;
  // Paginated records are numbered; the merged file is numbered again from its single first line.
  if (meta.ordinal !== undefined) meta.ordinal = 0;
  const numbered = records.map((line, index) =>
    line.replace(/^(\{"timestamp":"[^"]*","ordinal":)\d+/, (_, head: string) => head + (index + 1)));
  const history = [JSON.stringify(meta), ...numbered].join("\n") + "\n";
  if (Buffer.byteLength(history) > MAX_FILE) throw new Error("This handoff is larger than 64 MB.");
  return Buffer.from(history).toString("base64");
}

/** Put a transferred history among this computer's sessions, as a chat of its own in `cwd`. */
async function install(home: string, encoded: string, cwd: string): Promise<{ id: string; file: string }> {
  const text = Buffer.from(encoded, "base64").toString("utf8");
  const first = text.indexOf("\n");
  const meta = JSON.parse(text.slice(0, first)) as Meta | null;
  if (first < 0 || meta?.type !== "session_meta" || meta.payload.history_base) {
    throw new Error("This is not a supported Ragon handoff file.");
  }
  // A new id: this computer may still hold the chat this history came from, archived.
  const now = new Date();
  const timestamp = now.getTime().toString(16).padStart(12, "0");
  const random = randomUUID();
  // UUIDv7 uses 48 timestamp bits, then version 7, with the remaining random bits and variant.
  const id = `${timestamp.slice(0, 8)}-${timestamp.slice(8)}-7${random.slice(15)}`;
  const pad = (part: number) => String(part).padStart(2, "0");
  const date = `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`;
  const time = `${date}T${pad(now.getHours())}-${pad(now.getMinutes())}-${pad(now.getSeconds())}`;
  meta.payload.id = id;
  meta.payload.session_id = id;
  meta.payload.cwd = cwd;
  if (meta.payload.runtime_workspace_roots) meta.payload.runtime_workspace_roots = [cwd];
  const folder = path.join(home, "sessions", time.slice(0, 4), time.slice(5, 7), time.slice(8, 10));
  await fs.mkdir(folder, { recursive: true });
  const file = path.join(folder, "rollout-" + time + "-" + id + ".jsonl");
  const staging = await fs.mkdtemp(path.join(folder, ".ragon-import-"));
  const temporary = path.join(staging, "history");
  try {
    await fs.writeFile(temporary, JSON.stringify(meta) + text.slice(first), { mode: 0o600, flag: "wx" });
    await fs.link(temporary, file);
  } finally {
    await fs.rm(staging, { recursive: true, force: true });
  }
  return { id, file };
}

async function makeBundle(root: string, head: string, name: string | null, stash: string | null, file: string): Promise<string | null> {
  const upstream = await commit(root, "refs/remotes/origin/HEAD") ??
    (name ? await commit(root, "refs/remotes/origin/" + name) : null) ??
    await commit(root, "refs/remotes/origin/main") ?? await commit(root, "refs/remotes/origin/master");
  const base = upstream ? (await git(root, ["merge-base", head, upstream])).trim() : head;
  if (!stash && base === head) return null;
  const ref = "refs/ragon/handoff/" + randomUUID();
  await git(root, ["update-ref", ref, stash ?? head]);
  try {
    await git(root, ["bundle", "create", file, ref, "^" + base]);
    return (await readFile(file)).toString("base64");
  } finally {
    await git(root, ["update-ref", "-d", ref, stash ?? head]);
  }
}

/** Save a portable chat and Git bundle. Git keeps the source's changes in a named backup stash. */
export async function send(home: string, request: Request, threadId: string, cwd: string, file: string): Promise<{ archived: boolean }> {
  await requireEnabled(home);
  const source = await project(cwd);
  const saveFolder = await fs.realpath(path.dirname(file));
  const saveRelative = path.relative(source.root, saveFolder);
  if (!saveRelative || (!path.isAbsolute(saveRelative) && saveRelative !== ".." && !saveRelative.startsWith(".." + path.sep))) {
    throw new Error("Save the handoff file outside the project checkout.");
  }
  // Before the running turn is stopped for nothing, and again for what that turn left behind.
  await sendable(source);
  const thread = await stopAndRead(request, threadId, source);
  const history = await rollout(home, thread);
  const { root } = source;
  const head = await sendable(source);
  const name = await branch(root);
  const dirty = await status(root);
  const temp = await fs.mkdtemp(path.join(home, "handoff-"));
  const before = await commit(root, "refs/stash");
  const label = "Ragon handoff " + randomUUID();
  let stash: string | null = null;
  let failed = false;
  try {
    await fs.writeFile(path.join(temp, INTERRUPTED), `Ragon closed while it saved a chat handoff from ${root}. ` +
      (dirty ? `If your pending changes are missing there, they are in its Git stash "${label}". ` : "") +
      `If ${file} is missing, hand the chat off again.`);
    if (dirty) {
      await git(root, ["stash", "push", "--include-untracked", "--message", label]);
      stash = await commit(root, "refs/stash");
      if (!stash || stash === before) throw new Error("Git could not save the pending changes.");
    }
    if (await status(root) || await commit(root, "HEAD") !== head || await branch(root) !== name ||
        (stash && await commit(root, stash + "^1") !== head)) {
      throw new Error("The working tree changed while preparing the handoff.");
    }
    const bundle = await makeBundle(root, head, name, stash, path.join(temp, "project.bundle"));
    await atomicSave(file, { version: 1, repository: source.repository, folder: source.folder,
      head, branch: name, stash, bundle, rollout: history });
  } catch (error) {
    failed = true;
    if (stash && stash !== before) {
      try {
        await git(root, ["stash", "apply", "--index", stash]);
      } catch {
        throw new Error("The handoff failed. The pending changes are still saved in Git's Ragon handoff stash.");
      }
    }
    throw error;
  } finally {
    if (!failed || !closing) await fs.rm(temp, { recursive: true, force: true });
  }
  // The file is already complete. An archive error must not invite the user to overwrite it.
  try {
    await result(request, "thread/archive", { threadId });
    return { archived: true };
  } catch {
    return { archived: false };
  }
}

function parseTransfer(data: Buffer): Transfer {
  const value = JSON.parse(data.toString("utf8")) as Transfer | null;
  if (!value || value.version !== 1 || typeof value.repository !== "string" || typeof value.folder !== "string" ||
      typeof value.head !== "string" || !OID.test(value.head) ||
      (value.branch !== null && typeof value.branch !== "string") ||
      (value.stash !== null && (typeof value.stash !== "string" || !OID.test(value.stash) || !value.bundle)) ||
      (value.bundle !== null && typeof value.bundle !== "string") || typeof value.rollout !== "string") {
    throw new Error("This is not a supported Ragon handoff file.");
  }
  return value;
}

async function paths(root: string, ...args: string[]): Promise<string[]> {
  return (await git(root, args)).split("\0").filter(Boolean);
}

async function checkIgnored(root: string, existing: string, transfer: Transfer): Promise<void> {
  const touched = await paths(root, "diff", "--name-only", "-z", existing, transfer.head);
  if (transfer.stash) {
    touched.push(...await paths(root, "diff", "--name-only", "-z", transfer.head, transfer.stash));
    if (await commit(root, transfer.stash + "^3")) {
      touched.push(...await paths(root, "ls-tree", "-r", "--name-only", "-z", transfer.stash + "^3"));
    }
  }
  const files = await paths(root, "ls-files", "--others", "--ignored", "--exclude-standard", "-z");
  const ignored = new Set(files.map((file) => file.toLowerCase()));
  const directories = new Set<string>();
  const parents = (file: string) => file.split("/").slice(0, -1).map((_, i, parts) => parts.slice(0, i + 1).join("/"));
  for (const file of ignored) for (const dir of parents(file)) directories.add(dir);
  if (touched.some((file) => {
    const normalized = file.toLowerCase();
    return ignored.has(normalized) || directories.has(normalized) || parents(normalized).some((dir) => ignored.has(dir));
  })) throw new Error("The handoff would overwrite an ignored file in this checkout.");
}

/**
 * Take out of the checkout and its index what the import wrote, and nothing else. `head` is the commit
 * the import reached, `stash` the changes it applied on top, `previous` the commit it started from.
 * A file the import did not write keeps its saved content and its staged content, each as it is. Throws
 * before the first change when a file it did write, or one it removed, was changed or deleted here since.
 */
async function takeBack(root: string, temp: string, head: string, stash: string | null, previous: string): Promise<void> {
  const withIndex = (file: string) => (...args: string[]) => git(root, args, undefined, 60_000, { GIT_INDEX_FILE: path.join(temp, file) });
  const names = (...args: string[]) => paths(root, "diff", "--no-renames", "--name-only", "-z", ...args);
  // What the import left staged, and what it left in the files, the untracked ones among them.
  const staged = stash ? stash + "^2" : head;
  const written = withIndex("written");
  await written("read-tree", stash ?? head, ...(stash && await commit(root, stash + "^3") ? [stash + "^3"] : []));
  const files = (await written("write-tree")).trim();

  const imported = new Set([...await names(previous, files), ...await names(previous, staged)]);
  if ((await names("--cached", staged)).some((name) => imported.has(name))) throw new Error("A handed-off file was staged since.");
  // Git goes from one tree to the other as it switches branches: it refuses before it writes when a file
  // it has to change is not what the import wrote. The files are compared by content, in an index that
  // holds no file times: a save in the second of the import can have the time and the size of the import's.
  const checkout = withIndex("checkout");
  await checkout("read-tree", files);
  const kept = await names("--diff-filter=d", previous, files);
  if (kept.length) {
    await git(root, ["add", "--refresh", "--pathspec-from-file=-", "--pathspec-file-nul"], kept.join("\0"), 60_000,
      { GIT_INDEX_FILE: path.join(temp, "checkout"), GIT_LITERAL_PATHSPECS: "1" });
  }
  // Two states Git passes over without a word: it makes a deleted file again, and it writes over an ignored one.
  const lstat = (name: string) => present(path.join(root, name));
  for (const name of kept) {
    for (let at = name; at !== "."; at = path.posix.dirname(at)) {
      const found = await lstat(at);
      if (!found || (at !== name && !found.isDirectory())) throw new Error("A handed-off file was deleted since.");
    }
  }
  for (const name of await names("--diff-filter=A", files, previous)) {
    for (let at = name; at !== "."; at = path.posix.dirname(at)) {
      const found = await lstat(at);
      if (found && (at === name || !found.isDirectory())) throw new Error("A file the handoff removed is there again.");
    }
  }

  await checkout("read-tree", "-m", "-u", files, previous);
  await git(root, ["read-tree", "-m", "-i", staged, previous]);
  await git(root, ["update-index", "-q", "--refresh"]).catch(() => undefined);
}

/** Apply a transfer to a clean matching checkout, then continue its history on this app-server. */
export async function receive(home: string, request: Request, cwd: string, file: string): Promise<string> {
  await requireEnabled(home);
  const transfer = parseTransfer(await readFile(file));
  const destination = await project(cwd);
  if (transfer.repository !== destination.repository || transfer.folder !== destination.folder) {
    throw new Error("Choose a checkout of the same repository and the same project subfolder.");
  }
  const { root } = destination;
  const operation = await unfinished(root);
  if (operation) throw new Error(`Finish or abort the ${operation} in the destination checkout first.`);
  if (await status(root)) throw new Error("Commit or stash the destination checkout's changes first.");
  const previous = await commit(root, "HEAD");
  if (!previous) throw new Error("The destination has no Git commit.");
  const previousBranch = await branch(root);
  const nextRef = transfer.branch === null ? null : "refs/heads/" + transfer.branch;
  if (nextRef) await git(root, ["check-ref-format", nextRef]);
  const nextBefore = nextRef ? await commit(root, nextRef) : null;
  const temp = await fs.mkdtemp(path.join(home, "handoff-"));
  let switched = false;
  let updated = false;
  let applying = false;
  let applied = false;
  let installed: string | null = null;
  let failed = false;
  try {
    await fs.writeFile(path.join(temp, INTERRUPTED), `Ragon closed in the middle of a chat handoff to ${root}. ` +
      `Your own work there was at commit ${previous.slice(0, 12)} (${previousBranch ?? "no branch"}), and what you saved since is still in that folder. ` +
      `Some of the incoming changes may be there too; all of them are in ${file}.`);
    if (transfer.bundle) {
      const bundleFile = path.join(temp, "project.bundle");
      await fs.writeFile(bundleFile, Buffer.from(transfer.bundle, "base64"), { mode: 0o600 });
      await git(root, ["bundle", "unbundle", bundleFile]);
    }
    if (!await commit(root, transfer.head)) throw new Error("Fetch the source project's commits before importing this handoff.");
    if (nextBefore) await git(root, ["merge-base", "--is-ancestor", nextBefore, transfer.head]);
    if (transfer.stash && await commit(root, transfer.stash + "^1") !== transfer.head) throw new Error("The saved changes do not match the handoff commit.");
    await checkIgnored(root, previous, transfer);
    if (await status(root) || await commit(root, "HEAD") !== previous || await branch(root) !== previousBranch) {
      throw new Error("The destination checkout changed while preparing the handoff.");
    }
    if (nextRef && nextBefore) {
      await git(root, ["switch", "--quiet", "--no-overwrite-ignore", "--", transfer.branch!]);
      switched = true;
      if (nextBefore !== transfer.head) {
        await git(root, ["merge", "--ff-only", "--no-overwrite-ignore", transfer.head]);
        updated = true;
      }
    } else if (nextRef) {
      await git(root, ["switch", "--quiet", "--no-overwrite-ignore", "-c", transfer.branch!, transfer.head]);
      updated = switched = true;
    } else {
      await git(root, ["switch", "--quiet", "--no-overwrite-ignore", "--detach", transfer.head]);
      switched = true;
    }
    if (transfer.stash) {
      applying = true;
      await git(root, ["stash", "apply", "--index", transfer.stash]);
      applied = true;
    }
    const history = await install(home, transfer.rollout, cwd);
    installed = history.file;
    const opened = await result<{ thread: { id: string } }>(request, "thread/resume", {
      threadId: history.id, cwd, runtimeWorkspaceRoots: [cwd],
      approvalPolicy: "on-request", sandbox: "workspace-write", excludeTurns: true,
    });
    return opened.thread.id;
  } catch (error) {
    failed = true;
    if (installed) await fs.rm(installed, { force: true });
    if (switched) {
      try {
        // The app-server can take a while to answer, and the checkout is in use meanwhile.
        const reached = nextBefore && !updated ? nextBefore : transfer.head;
        const moved = await commit(root, "HEAD") !== reached || await branch(root) !== transfer.branch ||
          (previousBranch !== null && previousBranch !== transfer.branch && await commit(root, "refs/heads/" + previousBranch) !== previous);
        if (moved) throw new Error("A branch moved since.");
        const changed = applied || (applying && await status(root) !== "");
        await takeBack(root, temp, reached, changed ? transfer.stash : null, previous);
        if (!previousBranch) await git(root, ["update-ref", "--no-deref", "HEAD", previous]);
        else if (previousBranch !== transfer.branch) await git(root, ["symbolic-ref", "HEAD", "refs/heads/" + previousBranch]);
        if (updated && nextRef) await git(root, ["update-ref", ...(nextBefore ? [nextRef, nextBefore] : ["-d", nextRef]), transfer.head]);
      } catch {
        throw new Error("The handoff failed, and Git could not restore the destination checkout without losing work saved there meanwhile. That work is kept, next to the handoff's changes. The handoff file is intact.");
      }
    }
    throw error;
  } finally {
    if (!failed || !closing) await fs.rm(temp, { recursive: true, force: true });
  }
}
