// Codex's own approvals, in plain words, for the plain Work view (specs/DREAMFERENCE_RAGON_DESK_WORK.md
// §6.3 "Do what Codex does"): the two requests the server already sends, `item/commandExecution/requestApproval`
// and `item/fileChange/requestApproval`, shown as a sentence, with the command, the folder and the
// paths one click away under "Show details". Ragon adds no prompt of its own and no rule: the answer is the
// native decision (`accept`, `acceptForSession`, `decline`, `cancel`), offered only when the request
// lists it. Undo (§7.3) is named only where it applies: a change inside the task folder. Pure: no DOM.

import type { CommandDecision } from "./approvals";

type Json = Record<string, unknown>;
const isObject = (value: unknown): value is Json => typeof value === "object" && value !== null && !Array.isArray(value);
const text = (value: unknown): string | null => (typeof value === "string" && value.trim() ? value.trim() : null);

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
    if (flag > 0 && words[flag + 1] !== undefined) return words[flag + 1];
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

/** What a command does to files, read from its words; "other" when it is none of the known shapes. */
export function readCommand(command: string): CommandReading {
  const script = unwrapShell(command);
  // A line that chains, pipes or substitutes commands is not read: naming its first part would say less than it does.
  if (/&&|\|\||;|\||\n|\$\(|`/.test(script)) return { kind: "other", program: "", targets: [], compound: true };
  const first = script;
  const redirect = />>?\s*([^\s|&;]+)/.exec(first);
  const words = shellWords(first.replace(/>>?\s*[^\s|&;]+/g, " "));
  let index = 0;
  while (index < words.length && (/^[A-Za-z_][A-Za-z0-9_]*=/.test(words[index]) || ["sudo", "env", "command", "nohup", "time"].includes(words[index]))) index += 1;
  const program = (words[index] ?? "").replace(/^.*\//, "");
  const rest = words.slice(index + 1);
  const flags = rest.filter((word) => /^-/.test(word) || /^\/[A-Za-z]$/.test(word));
  const targets = rest.filter((word) => !flags.includes(word));
  const lower = program.toLowerCase();
  if (DELETE_PROGRAMS.has(lower)) return { kind: isForced(program, flags) ? "delete-forced" : "delete", program, targets };
  if (lower === "mv" || lower === "move" || lower === "move-item" || lower === "rename" || lower === "ren") return { kind: "move", program, targets };
  if (lower === "cp" || lower === "copy" || lower === "copy-item" || lower === "xcopy") return { kind: "copy", program, targets };
  if (redirect && !/^(\/dev\/null|nul|&\d)$/i.test(redirect[1])) return { kind: "overwrite", program: program || "echo", targets: [redirect[1]] };
  if (lower === "sed" && flags.some((flag) => /^-[a-zA-Z]*i/.test(flag) || flag.startsWith("--in-place"))) return { kind: "overwrite", program, targets: targets.slice(1) };
  if (lower === "tee" || lower === "touch" || lower === "truncate") return { kind: "overwrite", program, targets };
  return { kind: "other", program, targets: [] };
}

/** Whether a path lies in the task folder: relative without `..`, `~` aside, or an absolute path under it. */
export function isInside(root: string, target: string): boolean {
  const norm = (value: string) => value.replace(/\\/g, "/").replace(/\/+$/, "");
  const base = norm(root);
  const candidate = norm(target);
  if (!candidate || candidate.startsWith("~") || candidate.startsWith("$")) return false;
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
  return resolved === prefix || resolved.startsWith(`${prefix}/`);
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
  return { write: list(fileSystem.write), read: list(fileSystem.read), network };
}

function choicesFor(params: Json, what: "run" | "apply"): PlainChoice[] {
  const listed = Array.isArray(params.availableDecisions) ? params.availableDecisions.filter((entry): entry is string => typeof entry === "string") : null;
  const offered = (decision: string) => (listed ? listed.includes(decision) : true);
  const choices: PlainChoice[] = [];
  if (offered("accept")) choices.push({ label: "Allow", title: what === "run" ? "Let Ragon do this once" : "Let Ragon make these changes", decision: "accept", primary: true });
  if (offered("acceptForSession")) choices.push({ label: "Allow for this task", title: "Let Ragon do the same again in this task without asking", decision: "acceptForSession" });
  if (offered("decline")) choices.push({ label: "Don't allow", title: "Ragon does not do this and goes on", decision: "decline" });
  if (offered("cancel")) choices.push({ label: "Stop the task", title: "Ragon does not do this and stops", decision: "cancel" });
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
export function plainCommandApproval(params: Json, root: string, airgappedOn = false): PlainApprovalView {
  const command = text(params.command);
  const cwd = text(params.cwd);
  const reason = text(params.reason);
  const reading: CommandReading = command ? readCommand(command) : { kind: "other", program: "", targets: [] };
  const extra = extraPaths(params);
  const network = isObject(params.networkApprovalContext) ? text(params.networkApprovalContext.host) : null;
  const outsideTargets = reading.targets.filter((target) => !isInside(root, target));
  const outsideWrites = extra.write.filter((target) => !isInside(root, target));
  const cwdOutside = cwd !== null && !isInside(root, cwd);
  const outside = (reading.kind !== "other" && outsideTargets.length > 0) || outsideWrites.length > 0 || (reading.kind !== "other" && cwdOutside && reading.targets.some((t) => !t.startsWith("/")));
  const names = reading.targets.length > 0 ? nameList(reading.targets) : "files";
  let sentence: string;
  let covered = reading.kind !== "other" && !outside;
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
  if (outside) sentence += " This reaches outside this folder.";
  if (outsideWrites.length > 0 && reading.kind === "other") sentence = `Ragon wants permission to change files outside this folder: ${nameList(outsideWrites, true)}.`;
  if (extra.network || network) sentence += NET_WORDS(network, airgappedOn);
  if (reading.kind === "other" && extra.read.some((target) => !isInside(root, target)) && outsideWrites.length === 0) sentence = "Ragon wants permission to read files outside this folder.";
  const details: { label: string; value: string }[] = [];
  if (command) details.push({ label: "Command", value: command });
  if (cwd) details.push({ label: "Folder it runs in", value: cwd });
  if (reason) details.push({ label: "Why", value: reason });
  if (extra.write.length) details.push({ label: "Wants to write in", value: extra.write.join("\n") });
  if (extra.read.length) details.push({ label: "Wants to read in", value: extra.read.join("\n") });
  if (network) details.push({ label: "Network", value: network });
  return { title: "Ragon is asking first", sentence, undoNote: covered ? UNDO_NOTE : null, details, choices: choicesFor(params, "run") };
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
  } else if (grantRoot) {
    sentence = `Ragon wants to keep changing files in ${nameList([grantRoot])} without asking each time.`;
    covered = true;
  } else if (outsideFiles.length > 0) {
    sentence = `Ragon wants to change ${nameList(outsideFiles, true)}, outside this folder.`;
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
export function plainApproval(method: string, params: unknown, root: string, files: readonly string[] = [], airgappedOn = false): PlainApprovalView | null {
  const p = isObject(params) ? params : {};
  if (method === "item/commandExecution/requestApproval") return plainCommandApproval(p, root, airgappedOn);
  if (method === "item/fileChange/requestApproval") return plainFileChangeApproval(p, root, files);
  return null;
}

/** The paths of the file-change item a request is about (`itemId`), from the turns the window holds; none when unknown. */
export function fileChangePaths(turns: readonly { items: readonly unknown[] }[], params: unknown): string[] {
  const itemId = isObject(params) ? text(params.itemId) : null;
  if (!itemId) return [];
  for (const turn of turns) {
    for (const item of turn.items) {
      if (!isObject(item) || item.type !== "fileChange" || item.id !== itemId || !Array.isArray(item.changes)) continue;
      return item.changes.flatMap((change) => (isObject(change) && typeof change.path === "string" ? [change.path] : []));
    }
  }
  return [];
}
