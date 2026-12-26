// Codex's own approvals, in plain words, for the plain Work view (specs/DREAMFERENCE_RAGON_DESK_WORK.md
// §6.3 "Do what Codex does"): the two requests the server already sends, `item/commandExecution/requestApproval`
// and `item/fileChange/requestApproval`, shown as a sentence, with the command, the folder and the
// paths one click away under "Show details". Ragon adds no prompt of its own and no rule: the answer is the
// native decision (`accept`, `acceptForSession`, `decline`, `cancel`), offered only when the request
// lists it. Undo (§7.3) is named only where it applies: a change inside the task folder. Pure: no DOM.

import { approvalScope, mayAnswer, plainLine, type AskedItem, type ScopeLine } from "./approval-scope";
import { commandChoices, type CommandDecision } from "./approvals";

type Json = Record<string, unknown>;
const isObject = (value: unknown): value is Json => typeof value === "object" && value !== null && !Array.isArray(value);
const text = (value: unknown): string | null => (typeof value === "string" && value.trim() ? value.trim() : null);

/** The existing per-folder Files view stays available independently of this opt-in. */
export function deskFeatures(config: Record<string, unknown> | null, filesView: boolean, localComposer: boolean) {
  const enabled = isObject(config?.features) && config.features.desk_work === true;
  return { approvals: enabled && filesView, undo: enabled && filesView && localComposer };
}

export const UNDO_NOTE = "Changes inside this folder can be brought back with Undo.";

export interface PlainChoice {
  label: string;
  title: string;
  decision: CommandDecision;
  primary?: boolean;
}

export interface PlainApprovalView {
  title: string;
  /** One or two sentences in plain words. */
  sentence: string;
  /** Said when Undo covers the change, else null. */
  undoNote: string | null;
  /** Shown only after "Show details": the command, the folder, the paths, the reason as the server gave them. */
  details: { label: string; value: string }[];
  choices: PlainChoice[];
  /** Always on the card, not behind "Show details": the command or what happens to each file, the reason, the wider permissions, the host, the granted folder, another folder than the task's. */
  scope?: ScopeLine[];
}

/** The words of a shell command line, quotes taken off; good enough to name the files, never used to run anything. */
export function shellWords(line: string): string[] {
  const words: string[] = [];
  let current = "";
  let quote: string | null = null;
  let started = false;
  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i];
    if (quote) {
      if (ch === quote) quote = null;
      else if (ch === "\\" && quote === '"' && i + 1 < line.length) current += line[++i];
      else current += ch;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
      started = true;
    } else if (ch === "\\" && i + 1 < line.length) {
      current += line[++i];
      started = true;
    } else if (/\s/.test(ch)) {
      if (started || current) words.push(current);
      current = "";
      started = false;
    } else {
      current += ch;
      started = true;
    }
  }
  if (started || current) words.push(current);
  return words;
}

/** The inner script of `bash -lc "…"` and the like, else the command itself. */
export function unwrapShell(command: string): string {
  const words = shellWords(command);
  const shell = (words[0] ?? "").replace(/^.*[\\/]/, "").toLowerCase();
  if (["bash", "sh", "zsh", "dash"].includes(shell)) {
    const flag = words.findIndex((word, index) => index > 0 && /^-[a-z]*c[a-z]*$/.test(word));
    // Words after the script are positional arguments ($0, $1…): not read as the script alone.
    if (flag > 0 && words.length === flag + 2) return words[flag + 1];
    return command;
  }
  if (["powershell", "pwsh", "powershell.exe", "pwsh.exe"].includes(shell)) {
    const flag = words.findIndex((word, index) => index > 0 && /^-c(ommand)?$/i.test(word));
    if (flag > 0 && words[flag + 1] !== undefined) return words.slice(flag + 1).join(" ");
  }
  if (shell === "cmd" || shell === "cmd.exe") {
    const flag = words.findIndex((word, index) => index > 0 && /^\/c$/i.test(word));
    if (flag > 0) return words.slice(flag + 1).join(" ");
  }
  return command;
}

export type CommandKind = "delete-forced" | "delete" | "move" | "copy" | "overwrite" | "other";

export interface CommandReading {
  kind: CommandKind;
  /** The program, e.g. "rm". */
  program: string;
  /** The files or folders it names (flags taken off). */
  targets: string[];
  /** Several commands in one line: shown as such, never read as the first one. */
  compound?: boolean;
}

const DELETE_PROGRAMS = new Set(["rm", "unlink", "rmdir", "shred", "remove-item", "ri", "del", "erase", "rd"]);

function isForced(program: string, flags: string[]): boolean {
  const lower = program.toLowerCase();
  if (lower === "rm" || lower === "shred") return flags.some((flag) => /^-[a-zA-Z]*[fr][a-zA-Z]*$/.test(flag) || flag === "--force" || flag === "--recursive");
  if (lower === "remove-item" || lower === "ri") return flags.some((flag) => /^-(force|recurse)$/i.test(flag));
  if (lower === "del" || lower === "erase") return flags.some((flag) => /^\/(f|s|q)$/i.test(flag));
  if (lower === "rmdir" || lower === "rd") return flags.some((flag) => /^\/(s|q)$/i.test(flag));
  return false;
}

/** Anything that chains, backgrounds, pipes, substitutes or expands: such a line is never read as one command. */
const COMPOUND = /&&|\|\||[;|&\r\n$`]|<\(|>\(/;
const NULL_DEVICE = /^(\/dev\/null|nul)$/i;
const WINDOWS_PROGRAMS = new Set(["del", "erase", "rd", "rmdir", "xcopy", "copy", "move", "ren", "rename"]);

/** What a command does to files, read from its words; "other" when it is none of the known shapes. */
export function readCommand(command: string): CommandReading {
  // The line as typed is checked before the shell is unwrapped, so an operator outside `-c "…"` is seen too.
  if (COMPOUND.test(command)) return { kind: "other", program: "", targets: [], compound: true };
  const script = unwrapShell(command);
  // A line that chains, pipes or substitutes commands is not read: naming its first part would say less than it does.
  if (COMPOUND.test(script)) return { kind: "other", program: "", targets: [], compound: true };
  const redirects: { op: string; target: string }[] = [];
  let unreadable = false;
  const bare = script.replace(/\d*(>>?|<)\s*([^\s<>|&;]+)/g, (_all, op: string, target: string) => {
    // A quoted target is unquoted the way the words are; one that keeps a quote or is not one word is not read.
    let unquoted = target;
    if (/["']/.test(target)) {
      const parts = shellWords(target);
      if (parts.length !== 1 || /["']/.test(parts[0]) || /["']/.test(target.replace(/"[^"]*"|'[^']*'/g, ""))) unreadable = true;
      else unquoted = parts[0];
    }
    redirects.push({ op, target: unquoted });
    return " ";
  });
  // A stray redirection character left over (a `<<` here-document, a missing target) is not read either.
  if (/[<>]/.test(bare)) return { kind: "other", program: "", targets: [], compound: true };
  if (unreadable) return { kind: "other", program: "", targets: [] };
  const words = shellWords(bare);
  let index = 0;
  while (index < words.length && (/^[A-Za-z_][A-Za-z0-9_]*=/.test(words[index]) || ["sudo", "env", "command", "nohup", "time"].includes(words[index]))) index += 1;
  const program = (words[index] ?? "").replace(/^.*\//, "");
  const lower = program.toLowerCase();
  const rest = words.slice(index + 1);
  const windows = WINDOWS_PROGRAMS.has(lower);
  const isFlag = (word: string) => /^-/.test(word) || (windows && /^\/[A-Za-z]$/.test(word));
  const flags = rest.filter(isFlag);
  const targets = rest.filter((word) => !isFlag(word));
  const real = redirects.filter((entry) => !NULL_DEVICE.test(entry.target) && !/^&\d$/.test(entry.target));
  if (real.length > 0) {
    // Only a bare redirect, `echo` or `printf` is named by what it writes; any other command with a redirect is not read.
    const writes = real.filter((entry) => entry.op !== "<");
    if (["", "echo", "printf"].includes(lower) && real.length === writes.length && writes.length > 0) {
      return { kind: "overwrite", program: program || "echo", targets: writes.map((entry) => entry.target) };
    }
    return { kind: "other", program, targets: [] };
  }
  // Another way to name the destination or the path (`-t dir`, `--target-directory=dir`, `--flag=value`) is not read.
  if (flags.some((flag) => flag.includes("=") || /^--target-directory/.test(flag) || (["cp", "mv", "copy", "move"].includes(lower) && /^-[a-zA-Z]*t[a-zA-Z]*$/.test(flag)))) return { kind: "other", program, targets: [] };
  if (DELETE_PROGRAMS.has(lower)) return { kind: isForced(program, flags) ? "delete-forced" : "delete", program, targets };
  if (lower === "mv" || lower === "move" || lower === "move-item" || lower === "rename" || lower === "ren") return { kind: "move", program, targets };
  if (lower === "cp" || lower === "copy" || lower === "copy-item" || lower === "xcopy") return { kind: "copy", program, targets };
  if (lower === "tee" || lower === "touch" || lower === "truncate") return { kind: "overwrite", program, targets };
  return { kind: "other", program, targets: [] };
}

/** Whether a path lies in the task folder: relative without `..`, `~` aside, or an absolute path under it. */
export function isInside(root: string, target: string): boolean {
  const norm = (value: string) => value.replace(/\\/g, "/").replace(/\/+$/, "");
  const base = norm(root);
  const candidate = norm(target);
  if (!candidate || candidate.startsWith("~") || /[$`*?[{}!"']/.test(candidate) || /^[A-Za-z]:(?!\/)/.test(candidate)) return false;
  const absolute = candidate.startsWith("/") || /^[A-Za-z]:\//.test(candidate);
  const joined = absolute ? candidate : `${base}/${candidate}`;
  const parts: string[] = [];
  for (const part of joined.split("/")) {
    if (part === "" || part === ".") continue;
    if (part === "..") parts.pop();
    else parts.push(part);
  }
  const resolved = `${joined.startsWith("/") ? "/" : ""}${parts.join("/")}`;
  const resolvedBase = norm(base).split("/").filter((part) => part && part !== ".").join("/");
  const prefix = `${base.startsWith("/") ? "/" : ""}${resolvedBase}`;
  if (resolved !== prefix && !resolved.startsWith(`${prefix}/`)) return false;
  // Undo never snapshots a `.git` folder, so nothing under one counts as inside.
  return !resolved.slice(prefix.length).split("/").some((part) => part.toLowerCase() === ".git");
}

function nameList(names: string[], full = false): string {
  const shown = names.slice(0, 3).map((name) => `“${full ? name : name.replace(/[\\/]+$/, "").replace(/^.*[\\/](?=[^\\/])/, "")}”`);
  const more = names.length - shown.length;
  if (more > 0) return `${shown.join(", ")} and ${more} more`;
  return shown.length > 1 ? `${shown.slice(0, -1).join(", ")} and ${shown[shown.length - 1]}` : shown.join("");
}

function extraPaths(params: Json): { write: string[]; read: string[]; network: boolean } {
  const permissions = isObject(params.additionalPermissions) ? params.additionalPermissions : {};
  const fileSystem = isObject(permissions.fileSystem) ? permissions.fileSystem : {};
  const list = (value: unknown) => (Array.isArray(value) ? value.filter((entry): entry is string => typeof entry === "string") : []);
  const network = isObject(permissions.network) ? permissions.network.enabled === true : false;
  const read = list(fileSystem.read);
  const write = list(fileSystem.write);
  const entries = Array.isArray(fileSystem.entries) ? fileSystem.entries : [];
  for (const entry of entries) {
    if (!isObject(entry) || (entry.access !== "read" && entry.access !== "write")) continue;
    const place = isObject(entry.path) ? entry.path : {};
    // A glob or a special place cannot be shown to lie inside the folder: it is named as one that does not.
    const named = place.type === "path" && typeof place.path === "string" ? place.path : place.type === "glob_pattern" && typeof place.pattern === "string" ? place.pattern : "~a special place";
    (entry.access === "write" ? write : read).push(named);
  }
  return { write, read, network };
}

/** The same answers the developer card offers, in plain words; the lasting rules (always allow, a host) stay there. */
function choicesFor(params: Json, what: "run" | "apply", offerDeny = false): PlainChoice[] {
  const offered = what === "run"
    ? new Set<unknown>(commandChoices(params, false, offerDeny).map((choice) => choice.decision))
    : new Set<unknown>(Array.isArray(params.availableDecisions) ? params.availableDecisions : ["accept", "acceptForSession", "decline", "cancel"]);
  const choices: PlainChoice[] = [];
  if (offered.has("accept")) choices.push({ label: "Allow", title: what === "run" ? "Let Ragon do this once" : "Let Ragon make these changes", decision: "accept", primary: true });
  if (offered.has("acceptForSession")) choices.push({ label: "Allow for this task", title: "Let Ragon do the same again in this task without asking", decision: "acceptForSession" });
  if (offered.has("decline")) choices.push({ label: "Don't allow", title: "Ragon does not do this and goes on", decision: "decline" });
  if (offered.has("cancel")) choices.push({ label: "Stop the task", title: "Ragon does not do this and stops", decision: "cancel" });
  return choices;
}

const NET_WORDS = (host: string | null, airgappedOn: boolean) =>
  `${host ? ` It also wants to reach the network (${host}).` : " It also wants to reach the network."}${airgappedOn ? " Airgapped is on: allowing lets it reach the network." : ""}`;

/** Every `commandActions` entry only reads, lists or searches (Codex's own reading of the command). */
function onlyLooks(params: Json): boolean {
  const actions = Array.isArray(params.commandActions) ? params.commandActions : [];
  return actions.length > 0 && actions.every((action) => isObject(action) && ["read", "listFiles", "search"].includes(String(action.type)));
}

/** A command approval in plain words. */
export function plainCommandApproval(params: Json, root: string, airgappedOn = false, offerDeny = false): PlainApprovalView {
  const command = text(params.command);
  const cwd = text(params.cwd);
  const reason = text(params.reason);
  // Input to a program that is already running: what it does is unknown, so Undo is never promised.
  const reading: CommandReading = command && params.kind !== "writeStdin" ? readCommand(command) : { kind: "other", program: "", targets: [] };
  const extra = extraPaths(params);
  const network = isObject(params.networkApprovalContext) ? text(params.networkApprovalContext.host) : null;
  const outsideTargets = reading.targets.filter((target) => !isInside(root, target));
  const outsideWrites = extra.write.filter((target) => !isInside(root, target));
  const cwdOutside = cwd !== null && !isInside(root, cwd);
  const outside = (reading.kind !== "other" && outsideTargets.length > 0) || outsideWrites.length > 0 || (reading.kind !== "other" && cwdOutside && reading.targets.some((t) => !t.startsWith("/")));
  const names = reading.targets.length > 0 ? nameList(reading.targets) : "files";
  let sentence: string;
  let covered = reading.kind !== "other" && reading.targets.length > 0 && !outside;
  switch (reading.kind) {
    case "delete-forced":
      sentence = `Ragon wants to delete ${names} permanently, without asking again (${reading.program}).`;
      break;
    case "delete":
      sentence = `Ragon wants to delete ${names}.`;
      break;
    case "move": {
      const destination = reading.targets.length > 1 ? reading.targets[reading.targets.length - 1] : null;
      const sources = reading.targets.slice(0, -1);
      sentence = destination && sources.length > 0 ? `Ragon wants to move ${nameList(sources)} into ${nameList([destination])}.` : `Ragon wants to move or rename ${names}.`;
      break;
    }
    case "copy":
      sentence = `Ragon wants to copy ${names}.`;
      // A copy only adds files at the destination; Undo covers that when the destination is inside.
      break;
    case "overwrite":
      sentence = `Ragon wants to write over ${names}.`;
      break;
    default:
      sentence = reading.compound ? "Ragon wants to run several commands in a row." : reason ? `Ragon wants to run a command: ${reason.replace(/[.?!]+$/, "")}.` : onlyLooks(params) ? "Ragon wants to look at files." : "Ragon wants to run a command on this computer.";
      covered = false;
  }
  if (outsideWrites.length > 0 && reading.kind === "other") sentence = `Ragon wants permission to change files outside this folder: ${nameList(outsideWrites, true)}.`;
  else if (reading.kind === "other" && !reading.compound && extra.read.some((target) => !isInside(root, target))) sentence = "Ragon wants permission to read files outside this folder.";
  if (outside && reading.kind !== "other") sentence += " This reaches outside this folder.";
  if (extra.network || network) sentence += NET_WORDS(network, airgappedOn);
  const details: { label: string; value: string }[] = [];
  if (command) details.push({ label: "Command", value: command });
  if (cwd) details.push({ label: "Folder it runs in", value: cwd });
  if (reason) details.push({ label: "Why", value: reason });
  if (extra.write.length) details.push({ label: "Wants to write in", value: extra.write.join("\n") });
  if (extra.read.length) details.push({ label: "Wants to read in", value: extra.read.join("\n") });
  if (network) details.push({ label: "Network", value: network });
  else if (extra.network) details.push({ label: "Network", value: "enabled" });
  return { title: "Ragon is asking first", sentence, undoNote: covered ? UNDO_NOTE : null, details, choices: choicesFor(params, "run", offerDeny) };
}

/** A file-change approval in plain words; `files` are the paths the changes name, when the window knows them. */
export function plainFileChangeApproval(params: Json, root: string, files: readonly string[] = []): PlainApprovalView {
  const reason = text(params.reason);
  const grantRoot = text(params.grantRoot);
  const outsideFiles = files.filter((file) => !isInside(root, file));
  let sentence: string;
  let covered = false;
  if (grantRoot && !isInside(root, grantRoot)) {
    sentence = `Ragon wants to change files in a folder outside this one: ${nameList([grantRoot], true)}.`;
  } else if (outsideFiles.length > 0) {
    sentence = `Ragon wants to change ${nameList(outsideFiles, true)}, outside this folder.`;
  } else if (grantRoot) {
    sentence = `Ragon wants to keep changing files in ${nameList([grantRoot])} without asking each time.`;
    covered = true;
  } else if (files.length > 0) {
    sentence = `Ragon wants to change ${nameList([...files])}.`;
    covered = true;
  } else if (reason) {
    sentence = `Ragon wants to change files and says: ${reason.replace(/[.?!]+$/, "")}.`;
  } else {
    sentence = "Ragon wants to change files.";
  }
  const details: { label: string; value: string }[] = [];
  if (reason) details.push({ label: "Why", value: reason });
  if (grantRoot) details.push({ label: "Folder", value: grantRoot });
  if (files.length) details.push({ label: "Files", value: files.join("\n") });
  return { title: "Ragon is asking first", sentence, undoNote: covered ? UNDO_NOTE : null, details, choices: choicesFor(params, "apply") };
}

/** The plain card for a request, or null for a request the plain view leaves to the developer card. */
export function plainApproval(method: string, params: unknown, root: string, files: readonly string[] = [], airgappedOn = false, options: { undoCovered?: boolean; offerDeny?: boolean; item?: AskedItem } = {}): PlainApprovalView | null {
  const p = isObject(params) ? params : {};
  const view = method === "item/commandExecution/requestApproval" ? plainCommandApproval(p, root, airgappedOn, options.offerDeny) : method === "item/fileChange/requestApproval" ? plainFileChangeApproval(p, root, files) : null;
  // A request that lists no decision the card can answer is left to the developer card.
  // `options.undoCovered` is false where no snapshot is taken (a code project shown as files): then no card promises Undo.
  const item = options.item ?? {};
  const scope = approvalScope(method, p, item);
  // So is one whose request cannot be shown whole: that card says so and offers no Allow.
  if (scope.unshown.length) return null;
  const lines = [
    ...(scope.command ? [{ label: "Command", value: scope.command }] : []),
    ...(method === "item/fileChange/requestApproval" ? [{ label: "Files", value: (item.files ?? []).join("\n") }] : []),
    ...(scope.reason ? [{ label: "Why", value: scope.reason }] : []),
    ...scope.lines.filter((line) => line.label !== "In folder" || p.cwd !== root),
  ];
  const choices = (view?.choices ?? []).filter((choice) => mayAnswer(method, p, item, { decision: choice.decision }));
  return view && choices.length > 0 ? { ...view, sentence: plainLine(view.sentence), choices, scope: lines, undoNote: options.undoCovered !== false ? view.undoNote : null } : null;
}

/** The paths of the file-change item a request is about (`itemId`), from the turns the window holds; none when unknown. */
export function fileChangePaths(turns: readonly { items: readonly unknown[] }[], params: unknown): string[] {
  const itemId = isObject(params) ? text(params.itemId) : null;
  if (!itemId) return [];
  for (const turn of turns) {
    for (const item of turn.items) {
      if (!isObject(item) || item.type !== "fileChange" || item.id !== itemId || !Array.isArray(item.changes)) continue;
      return item.changes.flatMap((change) => (isObject(change) && typeof change.path === "string" ? [change.path, ...(isObject(change.kind) && typeof change.kind.move_path === "string" ? [change.kind.move_path] : [])] : []));
    }
  }
  return [];
}
