// Settings › Node (specs/DREAMFERENCE_RAGON_NODE.md §6.4): the Ragon nodes on the local
// network and the one this machine uses, through the launcher's own commands, as a shell has them:
// `ragon node list --json` (the same browse as `ragon node list`, names only: no address, URL or
// configured host is in it) and `ragon node use <name>`, which remembers the node in
// `$CODEX_HOME/node.json` as it always has (the last address stays its fallback after a failed
// browse). The window only ever sends a name, or a node's id when it advertises no name, from the
// list it was last given; never an address. Nothing browses until the page asks: an mDNS query at
// start-up would be a finding of the egress audit's app session. No Electron here.

import { execFile } from "node:child_process";

import { command } from "./platform";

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
}

export interface NodeList {
  features: { node_join_code: boolean };
  /** `client` chooses among the nodes; a `node` uses its own model server; `configured` names one. */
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
    execFile(started.file, started.args, { timeout: TIMEOUT_MS, shell: started.shell, windowsHide: true }, (error, stdout, stderr) => {
      if (error) reject(new Error(String(stderr || stdout || error.message).trim()));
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
    features: { node_join_code: false },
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

  async list(ragon: string, admin?: string | null): Promise<NodeList> {
    const [stdout, joinCode] = await Promise.all([
      run(ragon, ["node", "list", "--json"]),
      admin
        ? run(admin, ["node", "features"]).then(
          output => (JSON.parse(output) as NodeList["features"]).node_join_code === true,
        ).catch(() => false)
        : false,
    ]);
    const list = parseList(stdout);
    list.features.node_join_code = joinCode;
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
