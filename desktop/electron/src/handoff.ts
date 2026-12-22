import { createHash, randomUUID } from "node:crypto";
import fs from "node:fs/promises";
import path from "node:path";
import { parse } from "smol-toml";
import { git } from "./git";

const MAX_FILE = 64 * 1024 * 1024;
const OID = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;

const ROLLOUT_NAME = /^rollout-[0-9T-]+-[0-9a-f-]{36}\.jsonl$/;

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
  rolloutName: string;
};

export async function enabled(home: string | null): Promise<boolean> {
  if (!home) return false;
  try {
    const features = parse(await fs.readFile(path.join(home, "config.toml"), "utf8")).features;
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
  const root = await fs.realpath((await git(resolved, ["rev-parse", "--show-toplevel"])).trim());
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

async function commit(root: string, ref: string): Promise<string | null> {
  return (await git(root, ["rev-parse", "--verify", "--quiet", ref + "^{commit}"]).catch(() => "")).trim() || null;
}

async function branch(root: string): Promise<string | null> {
  return (await git(root, ["symbolic-ref", "--quiet", "--short", "HEAD"]).catch(() => "")).trim() || null;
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
  const active = thread.turns.find((turn) => turn.status === "inProgress");
  if (active) {
    await result(request, "turn/interrupt", { threadId, turnId: active.id });
    thread = await read();
  }
  if (thread.status.type === "active" || thread.turns.some((turn) => turn.status === "inProgress")) {
    throw new Error("The turn is still stopping. Try handing off again once it has stopped.");
  }
  if (thread.ephemeral || !thread.path) throw new Error("This chat has no saved history to hand off.");
  return thread;
}

async function rollout(home: string, thread: Thread): Promise<{ rollout: string; rolloutName: string }> {
  const sessions = await fs.realpath(path.join(home, "sessions"));
  const file = await fs.realpath(thread.path!);
  const relative = path.relative(sessions, file);
  const name = path.basename(file);
  if (!relative || relative.startsWith(".." + path.sep) || relative === ".." ||
      path.isAbsolute(relative) || !ROLLOUT_NAME.test(name) || !name.endsWith("-" + thread.id + ".jsonl")) {
    throw new Error("The chat history is outside the local sessions folder.");
  }
  return { rollout: (await readFile(file)).toString("base64"), rolloutName: name };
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
  const thread = await stopAndRead(request, threadId, source);
  const history = await rollout(home, thread);
  const { root } = source;
  const head = await commit(root, "HEAD");
  if (!head) throw new Error("Commit the initial project files before handing off.");
  if (source.folder && (await git(root, ["cat-file", "-t", head + ":" + source.folder]).catch(() => "")).trim() !== "tree") {
    throw new Error("Commit the project subfolder before handing off.");
  }
  const name = await branch(root);
  const dirty = await status(root);
  if (dirty !== await git(root, ["status", "--porcelain", "--untracked-files=all", "--ignore-submodules=dirty"])) {
    throw new Error("Save pending changes in submodules before handing off.");
  }
  const temp = await fs.mkdtemp(path.join(home, "handoff-"));
  const before = await commit(root, "refs/stash");
  let stash: string | null = null;
  try {
    if (dirty) {
      await git(root, ["stash", "push", "--include-untracked", "--message", "Ragon handoff " + randomUUID()]);
      stash = await commit(root, "refs/stash");
      if (!stash || stash === before) throw new Error("Git could not save the pending changes.");
    }
    if (await status(root) || await commit(root, "HEAD") !== head || await branch(root) !== name ||
        (stash && await commit(root, stash + "^1") !== head)) {
      throw new Error("The working tree changed while preparing the handoff.");
    }
    const bundle = await makeBundle(root, head, name, stash, path.join(temp, "project.bundle"));
    await atomicSave(file, { version: 1, repository: source.repository, folder: source.folder,
      head, branch: name, stash, bundle, ...history });
  } catch (error) {
    if (stash && stash !== before) {
      try {
        await git(root, ["stash", "apply", "--index", stash]);
      } catch {
        throw new Error("The handoff failed. The pending changes are still saved in Git's Ragon handoff stash.");
      }
    }
    throw error;
  } finally {
    await fs.rm(temp, { recursive: true, force: true });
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
      (value.bundle !== null && typeof value.bundle !== "string") || typeof value.rollout !== "string" ||
      typeof value.rolloutName !== "string" || !ROLLOUT_NAME.test(value.rolloutName)) {
    throw new Error("This is not a supported Ragon handoff file.");
  }
  return value;
}

async function paths(root: string, ...args: string[]): Promise<string[]> {
  return (await git(root, args)).split("\0").filter(Boolean);
}

async function checkIgnored(root: string, existing: string, transfer: Transfer): Promise<string[]> {
  const touched = await paths(root, "diff", "--name-only", "-z", existing, transfer.head);
  let untracked: string[] = [];
  if (transfer.stash) {
    touched.push(...await paths(root, "diff", "--name-only", "-z", transfer.head, transfer.stash));
    if (await commit(root, transfer.stash + "^3")) {
      untracked = await paths(root, "ls-tree", "-r", "--name-only", "-z", transfer.stash + "^3");
      touched.push(...untracked);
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
  return untracked;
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
  let untracked: string[] = [];
  try {
    if (transfer.bundle) {
      const bundleFile = path.join(temp, "project.bundle");
      await fs.writeFile(bundleFile, Buffer.from(transfer.bundle, "base64"), { mode: 0o600 });
      await git(root, ["bundle", "unbundle", bundleFile]);
    }
    if (!await commit(root, transfer.head)) throw new Error("Fetch the source project's commits before importing this handoff.");
    if (nextBefore) await git(root, ["merge-base", "--is-ancestor", nextBefore, transfer.head]);
    if (transfer.stash && await commit(root, transfer.stash + "^1") !== transfer.head) throw new Error("The saved changes do not match the handoff commit.");
    untracked = await checkIgnored(root, previous, transfer);
    const historyPath = path.join(temp, transfer.rolloutName);
    await fs.writeFile(historyPath, Buffer.from(transfer.rollout, "base64"), { mode: 0o600 });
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
    }
    const opened = await result<{ thread: { id: string } }>(request, "thread/fork", {
      threadId: "", path: historyPath, cwd, runtimeWorkspaceRoots: [cwd],
      approvalPolicy: "on-request", sandbox: "workspace-write", deferGoalContinuation: true,
    });
    return opened.thread.id;
  } catch (error) {
    if (switched) {
      try {
        if (applying) {
          await git(root, ["reset", "--hard", "--no-recurse-submodules", transfer.head]);
          if (untracked.length) await git(root, ["--literal-pathspecs", "clean", "-f", "--", ...untracked]);
        }
        if (updated && nextRef && nextBefore) {
          await git(root, ["reset", "--hard", "--no-recurse-submodules", nextBefore]);
        }
        await git(root, ["switch", "--quiet", "--no-overwrite-ignore",
          ...(previousBranch ? ["--", previousBranch] : ["--detach", previous])]);
        if (updated && nextRef && !nextBefore) await git(root, ["update-ref", "-d", nextRef, transfer.head]);
      } catch {
        throw new Error("The handoff failed and Git could not restore the destination checkout. The handoff file is intact.");
      }
    }
    throw error;
  } finally {
    await fs.rm(temp, { recursive: true, force: true });
  }
}
