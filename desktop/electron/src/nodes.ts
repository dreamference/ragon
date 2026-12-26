// Settings › Node (specs/DREAMFERENCE_RAGON_NODE.md §6.4): the Ragon nodes on the local
// network and the one this machine uses, through the launcher's own commands, as a shell has them:
// `ragon node list --json` (the same browse as `ragon node list`, names only: no address, URL or
// configured host is in it) and `ragon node use <name>`, which remembers the node in
// `$CODEX_HOME/node.json` as it always has (the last address stays its fallback after a failed
// browse). The window only ever sends a name, or a node's id when it advertises no name, from the
// list it was last given; never an address. Nothing browses until the page asks: an mDNS query at
// start-up would be a finding of the egress audit's app session. No Electron here.

import { execFile } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

import { command } from "./platform";
import { execTimed, ONLY_READS, resultLost } from "../../shared/server";

export interface NodeEntry {
  name: string;
  id: string;
  /** What `ragon node use` is given to choose this node; null when it can be chosen by no name. */
  choice: string | null;
  inUse: boolean;
  model: string | null;
  contextTokens: number | null;
  state: string;
  version: string;
  coding: boolean;
  /** Whether it is a primary with accounts, which can take a node in: the rule of `ragon node request`. */
  takesNodes: boolean;
}

export interface NodeList {
  /** `client` chooses among the nodes; a `node` uses its cluster's primary, or its own model server without one; `configured` names one. */
  thisMachine: "client" | "node" | "configured";
  nodes: NodeEntry[];
  /** The remembered node, when it did not answer this browse. */
  rememberedAway: { name: string; id: string } | null;
  /** A line about the network (Wi-Fi power saving) when a browse missed. */
  hint: string | null;
}

/** A browse waits up to a few seconds, and each answering node's model server two more. */
const TIMEOUT_MS = 30_000;

/** A name or id `ragon node use` takes, and nothing that reads as an address or an option. */
const CHOICE = /^[A-Za-z0-9][A-Za-z0-9_-]{0,62}$/;

function run(ragon: string, args: string[]): Promise<string> {
  return new Promise((resolve, reject) => {
    const started = command(ragon, args);
    execTimed(started.file, started.args, { timeout: TIMEOUT_MS, shell: started.shell, windowsHide: true, look: args[1] === "use" ? "Look at which node is in use." : ONLY_READS }, (error, stdout, stderr) => {
      if (error) reject(new Error(resultLost(error, stderr) ?? String(stderr || stdout || error.message).trim()));
      else resolve(String(stdout));
    });
  });
}

/** The list's JSON: the last line of `ragon node list --json` that is an object (a notice may come first). */
export function parseList(stdout: string): NodeList {
  const line = stdout.split("\n").map((text) => text.trim()).filter((text) => text.startsWith("{")).pop();
  if (!line) throw new Error("ragon node list --json printed no list: this ragon is older than the app");
  const parsed = JSON.parse(line) as Partial<NodeList>;
  const machine = parsed.thisMachine === "node" || parsed.thisMachine === "configured" ? parsed.thisMachine : "client";
  const nodes = Array.isArray(parsed.nodes) ? parsed.nodes.filter((node): node is NodeEntry => typeof node === "object" && node !== null) : [];
  return {
    thisMachine: machine,
    nodes: nodes.map((node) => ({
      name: String(node.name ?? ""),
      id: String(node.id ?? ""),
      // Its name, else its id: whichever passes as a plain word (an mDNS name may hold a space or a dot).
      choice: [node.choice, node.name, node.id].find((text): text is string => typeof text === "string" && CHOICE.test(text)) ?? null,
      inUse: node.inUse === true,
      model: typeof node.model === "string" ? node.model : null,
      contextTokens: typeof node.contextTokens === "number" ? node.contextTokens : null,
      state: String(node.state ?? ""),
      version: String(node.version ?? ""),
      coding: node.coding === true,
      takesNodes: node.takesNodes === true,
    })),
    rememberedAway: parsed.rememberedAway && typeof parsed.rememberedAway === "object"
      ? { name: String(parsed.rememberedAway.name ?? ""), id: String(parsed.rememberedAway.id ?? "") }
      : null,
    hint: typeof parsed.hint === "string" ? parsed.hint : null,
  };
}

/**
 * Settings › Notifications and Connections: what the messenger bridges and the paired devices say
 * of themselves, from read-only status commands of the launcher. A fixed list, nothing the window
 * sends is passed on but the name of one of its entries; a command that fails says so in its place.
 */
export const STATUS_COMMANDS = {
  messengers: [["chat", "status"], ["signal", "status"]],
  devices: [["web", "devices"]],
} as const satisfies Record<string, readonly (readonly string[])[]>;
export type StatusKind = keyof typeof STATUS_COMMANDS;

const STATUS_LIMIT = 8000;

export function isStatusKind(value: unknown): value is StatusKind {
  return typeof value === "string" && Object.prototype.hasOwnProperty.call(STATUS_COMMANDS, value);
}

/** The commands' outputs under their own names, each cut to a screenful; a failure is its message. */
export async function statusText(ragon: string, kind: unknown): Promise<string> {
  if (!isStatusKind(kind)) throw new Error("unknown status");
  const parts: string[] = [];
  for (const args of STATUS_COMMANDS[kind]) {
    const text = await run(ragon, [...args]).then((output) => output.trim() || "(nothing to report)", (error: Error) => `not available: ${error.message.split("\n")[0]}`);
    parts.push(`ragon ${args.join(" ")}\n${text.slice(0, STATUS_LIMIT)}`);
  }
  return parts.join("\n\n");
}

/** Lists the nodes and remembers which choices the window may send back. */
export class Nodes {
  private choices = new Set<string>();

  async list(ragon: string): Promise<NodeList> {
    const list = parseList(await run(ragon, ["node", "list", "--json"]));
    this.choices = new Set(list.thisMachine === "client" ? list.nodes.flatMap((node) => (node.choice ? [node.choice] : [])) : []);
    return list;
  }

  /** `ragon node use <choice>` for a node of the last list; resolves with what it printed. */
  use(ragon: string, choice: unknown): Promise<string> {
    if (typeof choice !== "string" || !CHOICE.test(choice) || !this.choices.has(choice)) {
      return Promise.reject(new Error("choose a node from the list"));
    }
    return run(ragon, ["node", "use", choice]).then((output) => output.trim());
  }
}

/** The installer's one question (specs/DREAMFERENCE_FRONTDOOR.md R2): what this machine is. */
export type InstallKind = "first" | "join";
/** What the first start needs of it: whether to ask, this node's own id, and how a primary adds it. */
export interface InstallQuestion {
  ask: boolean;
  self: string | null;
  /** What to run on the chosen primary; null when there is nothing to ask. */
  command: string | null;
  /** What an administrator runs here for the id that `command` leaves open, when this person may not read it. */
  readId?: string;
}

export interface Machine {
  platform: NodeJS.Platform;
  home: string;
  user: string;
  env: NodeJS.ProcessEnv;
  /** The root the system paths hang from; the tests point it at their own folder. */
  root?: string;
  /** The profile folder of the account a primary logs in to on a Windows node, null without one. */
  jobProfile?: () => Promise<string | null>;
  /** The command line of a Windows service, null when it cannot be read. */
  serviceCommand?: (service: string) => Promise<string | null>;
}

/**
 * What is there while the node of a Mac or a Windows machine is installed, and the node's id. The id
 * is no mark of it: the uninstall of a Windows node keeps it with the data. There the record and the
 * program go with the service (`Uninstall-RagonNode` in install.ps1).
 */
function nodeFiles({ platform, env, root = "/" }: Machine): { installed: string[]; id: string } | null {
  if (platform === "darwin") {
    return {
      installed: [path.join(root, "Library/LaunchDaemons/ai.dreamference.ragon-node.plist")],
      id: path.join(root, "Library/Application Support/Ragon/.config/dreamference/node-id"),
    };
  }
  if (platform === "win32" && env.ProgramData && env.ProgramFiles) {
    const programs = path.join(env.ProgramFiles, "Ragon");
    return {
      installed: [path.join(programs, "node-install"), path.join(programs, "current", "bin", "ragon.exe")],
      id: path.join(env.ProgramData, "Ragon", "node-id"),
    };
  }
  return null;
}

/** The key of the primary a node follows, below the home of the account that keeps it (`primary_pin.rs`). */
const PRIMARY_KEY = path.join(".config", "dreamference", "primary-jwt.pub.pem");

/** Whether `file` is there, also in another account's folder: only a missing file is said to be missing. */
function isThere(file: string): boolean {
  try {
    fs.statSync(file);
    return true;
  } catch (error) {
    return ["EACCES", "EPERM"].includes((error as NodeJS.ErrnoException).code ?? "");
  }
}

/** False only when the system refuses `file` to this person; a missing file is not refused. */
function mayRead(file: string): boolean {
  try {
    fs.readFileSync(file);
    return true;
  } catch (error) {
    return !["EACCES", "EPERM"].includes((error as NodeJS.ErrnoException).code ?? "");
  }
}

/**
 * Whether this node follows a primary, whichever way it was paired and whichever installer it is from.
 * The installed service keeps the key in its state folder (`node_account.rs`); a node paired before it
 * did has it with the account that was paired.
 */
async function isPaired({ platform, home, env, root = "/", jobProfile = windowsJobProfile }: Machine): Promise<boolean> {
  if (platform === "win32") {
    // Closed to this person, but Windows still tells a file that is refused from one that is missing.
    if (env.ProgramData && isThere(path.join(env.ProgramData, "Ragon", "node", PRIMARY_KEY))) return true;
    const profile = await jobProfile();
    return profile !== null && isThere(path.join(profile, PRIMARY_KEY));
  }
  // The service makes the key's folder for its first pairing and closes it as it writes the key. What a
  // closed folder holds this person cannot tell, and then the question is not asked.
  const kept = path.join(root, "Library/Application Support/Ragon/node", PRIMARY_KEY);
  return fs.existsSync(path.join(home, PRIMARY_KEY)) || (fs.existsSync(path.dirname(kept)) && isThere(kept));
}

/** What a line of PowerShell prints; null when it fails or prints nothing. */
function powershell(script: string): Promise<string | null> {
  const program = path.join(process.env.SystemRoot ?? "C:\\Windows", "System32", "WindowsPowerShell", "v1.0", "powershell.exe");
  return new Promise((resolve) => {
    execFile(program, ["-NoProfile", "-NonInteractive", "-Command", script], { timeout: 10_000, windowsHide: true },
      (error, stdout) => resolve(error ? null : String(stdout).trim() || null));
  });
}

/** By the account's SID, as install.ps1 finds it: an account removed earlier can leave a folder of the same name. */
const windowsJobProfile = () => powershell(`$u = Get-LocalUser -Name ${WINDOWS_JOB_ACCOUNT} -ErrorAction Stop; `
  + "(Get-ItemProperty -LiteralPath ('HKLM:\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList\\' + $u.SID.Value) -ErrorAction Stop).ProfileImagePath");

/** From the registry, where every user may read it. */
export const windowsServiceCommand = (service: string) => powershell(
  `(Get-ItemProperty -LiteralPath 'HKLM:\\SYSTEM\\CurrentControlSet\\Services\\${service}' -ErrorAction Stop).ImagePath`);

const NODE_ID = /^[A-Za-z0-9][A-Za-z0-9_-]{0,62}$/;
/** An account or host name that reads as one plain word in a shell. */
const WORD = /^[A-Za-z0-9_][A-Za-z0-9_.-]{0,252}$/;
/** The name of a node's service, as the supervisor takes it (`service_name_ok`, supervisor/src/firewall.rs). */
const SERVICE_NAME = /^[A-Za-z0-9_-]{1,64}$/;
/** The account a primary logs in to on a Windows node (`$NodeJobAccount` in install.ps1). */
export const WINDOWS_JOB_ACCOUNT = "RagonJob";

export const installKindFile = (home: string) => path.join(home, ".config", "dreamference", "install-kind");

function readWord(file: string): string {
  try {
    return fs.readFileSync(file, "utf8").trim();
  } catch {
    return "";
  }
}

/**
 * The id that a Windows node announces on the network: `--advertise <id>` in its service's command line.
 * Each version's install.ps1 puts it there and `ragon update` leaves the service as it is, so a node
 * that an older version installed has it too. The id's own file is closed to standard users (#1494).
 */
async function advertisedId(record: string, serviceCommand: NonNullable<Machine["serviceCommand"]>): Promise<string> {
  const service = /^service=(.*)$/m.exec(readWord(record))?.[1].trim() ?? "";
  if (!SERVICE_NAME.test(service)) return "";
  // Words as `quote_windows_arg` writes them (supervisor/src/cli.rs); those after `--` are the model server's.
  const words: string[] = (await serviceCommand(service))?.match(/(?:[^\s"]|"(?:\\.|[^"\\])*")+/g) ?? [];
  const own = words.includes("--") ? words.slice(0, words.indexOf("--")) : words;
  return own.includes("--advertise") ? own[own.indexOf("--advertise") + 1] ?? "" : "";
}

/**
 * Whether this first start asks the installer's question: only on a Mac or Windows machine with the
 * node installed (OP26: a client is never asked) that follows no primary and whose installer has no
 * answer saved. It asks nothing of the network: a browse at start-up would be a finding of the egress
 * audit.
 */
export async function installQuestion(machine: Machine): Promise<InstallQuestion> {
  const files = nodeFiles(machine);
  // The installers keep "Add to my cluster" in a file of its own until the machine is paired.
  const joining = path.join(path.dirname(installKindFile(machine.home)), "joins-cluster");
  const answered = ["first", "join"].includes(readWord(installKindFile(machine.home))) || fs.existsSync(joining);
  if (!files || answered || !files.installed.every((file) => fs.existsSync(file)) || await isPaired(machine)) return { ask: false, self: null, command: null };
  let id = readWord(files.id);
  const closed = machine.platform === "win32" && !mayRead(files.id);
  if (closed) id = await advertisedId(files.installed[0], machine.serviceCommand ?? windowsServiceCommand);
  const user = machine.platform === "win32" ? WINDOWS_JOB_ACCOUNT : machine.user;
  const command = (node: string) => `ragon-admin node add ${node} --user ${WORD.test(user) ? user : "<account>"}`;
  if (NODE_ID.test(id)) return { ask: true, self: id, command: command(id) };
  // The service names no id: there is one all the same, and installing again is refused.
  if (closed) {
    return { ask: true, self: null, command: command("<node id>"), readId: `Get-Content -LiteralPath '${files.id.replaceAll("'", "''")}'` };
  }
  // `node add` asks this machine for its id, whatever name it is given: without one it can only refuse.
  return { ask: true, self: null, command: null };
}

/** Saves the answer where the installers save theirs, so that neither asks again. */
export function saveInstallKind(home: string, kind: unknown): void {
  if (kind !== "first" && kind !== "join") throw new Error("unknown kind of install");
  const file = installKindFile(home);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${kind}\n`);
}
