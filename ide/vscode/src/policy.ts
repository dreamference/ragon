// The extension host's filter between the Ragon panel and its `ragon app-server` child
// (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §3.4): every frame, both ways, goes through the shared
// policy module (desktop/shared/policy.ts), the one the desktop app's main process uses, which
// compiles in `ragon-rs/web/policy.json`, the file `ragon web` enforces. The panel's requests are
// vetted by `vetOutgoing`; an answer goes only to a request the server is still waiting on; a thread
// opener loses the dropped thread fields; what is refused at `/airgapped on` is refused here too.
// A refusal is answered the way the desktop app answers it (`{ __ragonFailed: message }`).
// The editor supplies its display language for panel messages.

import path from "node:path";
import {
  POLICY,
  airgapThread,
  levelMatters,
  namedPrompt,
  threadPlace,
  vetDesktopAccount,
  vetOutgoing,
  type Policy,
  type PromptSource,
  type WorkspaceSandbox,
} from "../../../desktop/shared/policy";
// Plain Node, no Electron: the desktop app's own reading of the Ask folders, so both hosts tell an Ask thread the same way.
import { env } from "vscode";
import { stringsFor } from "./strings";
import { allowsHost } from "./answers";
import { WaitingRequests } from "./waiting";
import { automationsEnabledByRequirements, folderOf, isWorkFolder } from "../../../desktop/electron/src/ask";

export { POLICY, airgapThread, levelMatters, namedPrompt };

type JsonObject = Record<string, unknown>;

/** The key of a refusal, as the desktop app's main process answers its window (desktop/electron/src/api.ts `FAILED`). */
export const FAILED = "__ragonFailed";

/** A refused frame's answer to the panel. */
export type Refusal = { [FAILED]: string };

const isObject = (value: unknown): value is JsonObject => typeof value === "object" && value !== null && !Array.isArray(value);

/** A refusal with its reason, never with what the frame carried beyond what the shared policy says. */
export function refusal(error: unknown): Refusal {
  return { [FAILED]: error instanceof Error ? error.message : String(error) };
}

/** Whether an answer to the panel is a refusal. */
export function isRefusal(answer: unknown): answer is Refusal {
  return isObject(answer) && typeof answer[FAILED] === "string";
}

/** What the host knows when one panel message is vetted; it resolves the air-gap level and the prompt first. */
export interface EditorPromptsOptions {
  /** The prompt `promptToCompose` named for the message, composed beforehand by `ragon prompt show <name> --composed`. */
  prompt: { name: string; text: string } | null;
  /** Whether the level that judges the message is `on`; a host that could not tell passes true. */
  airgapped: boolean;
  /**
   * The root of the Ask folders, `askRoot(<ragon's home>)` as the desktop app computes it. The
   * extension's child shares that home with the app, so its thread list holds the app's Ask threads:
   * they keep their folder and sandbox here too, told by their folder under this root.
   */
  askRoot: string;
  /** The user's workspace sandbox; without it no network and no extra roots. */
  workspaceSandbox?(threadId: string): WorkspaceSandbox;
  /** Overrides the requirements reader (tests); the live host leaves it unset. */
  automationsEnabled?(): boolean;
}

/**
 * The prompt a host composes before vetting `message` (`namedPrompt`), or null: none is named, or it
 * is an Ask thread's or a phone repository's, which the panel never starts (so no `ragon` runs for it).
 */
export function promptToCompose(message: unknown, policy: Policy = POLICY): string | null {
  const name = namedPrompt(message, policy);
  return name !== null && !policy.scratchPrompts.has(name) && !policy.repoPrompts.has(name) ? name : null;
}

/**
 * The policy's view of the editor while one panel message is vetted. The panel shows Work only
 * (§3.3), so it starts no Ask thread; it is the owner's editor, never a phone bridge, and has no
 * phone repository checkouts.
 */
export class EditorPrompts implements PromptSource {
  constructor(private readonly options: EditorPromptsOptions) {}

  composed(name: string): string {
    if (POLICY.scratchPrompts.has(name)) throw new Error(stringsFor(env.language).noAskThreads);
    const prompt = this.options.prompt;
    if (prompt && prompt.name === name) return prompt.text;
    throw new Error(stringsFor(env.language).noPrompt.replace("{name}", () => name));
  }

  newScratchFolder(): string {
    throw new Error(stringsFor(env.language).noAskThreads);
  }

  scratchFolderOf(threadId: string): string | null {
    return folderOf(this.options.askRoot, threadId);
  }

  airgappedOn(_threadId: string | null = null): boolean {
    return this.options.airgapped;
  }

  repoCheckout(_cwd: string): boolean | null {
    return null;
  }

  repoThreadCwd(_threadId: string): string | null {
    return null;
  }

  repoThreadFullAccess(_threadId: string): boolean {
    return false;
  }

  isBridge(): boolean {
    return false;
  }

  /** The requirements gate `in_app_local_automation` (AUTOMATIONS §1.1 row 2), read beside the Ask root as the desktop app reads it. */
  automationsEnabled(): boolean {
    return (this.options.automationsEnabled ?? (() => automationsEnabledByRequirements(this.options.askRoot ? path.dirname(this.options.askRoot) : "")))();
  }

  workFolder(cwd: string): boolean {
    return isWorkFolder(this.options.askRoot, cwd);
  }

  workspaceSandbox(threadId: string): WorkspaceSandbox {
    return this.options.workspaceSandbox?.(threadId) ?? { networkAccess: false, writableRoots: [], excludeTmpdirEnvVar: false, excludeSlashTmp: false };
  }
}

/** What the child wrote, after the filter: a frame for the panel, or a line that is not the protocol. */
export type FromServer = { deliver: JsonObject } | { protocolError: string } | { stateLimit: true };

/** What the panel sent, after the filter: a frame for the child, or the refusal the panel gets instead. */
export type FromPanel = { send: JsonObject } | { refuse: Refusal };

/** Bounds on what a child's output can make the host remember. */
export const MAX_PLACES = 4096;
export const MAX_PENDING = 256;
export const STATE_LIMIT = "app-server state limit exceeded";

/**
 * The filter of one `ragon app-server` child: the server's requests still waiting on an answer and
 * the folder of each thread the server named. A new child starts with a new filter (`reset`).
 */
export class PolicyFilter {
  private readonly places = new Map<string, string>();
  private readonly pending: WaitingRequests;

  /** `platform`: the system the child runs on, which is the host's own. */
  constructor(private readonly policy: Policy = POLICY, platform: NodeJS.Platform = process.platform) {
    this.pending = new WaitingRequests((thread) => this.placeOf(thread), platform === "win32");
  }

  /** Forgets every pending request and thread folder: the child exited or a new one started. */
  reset(): void {
    this.pending.clear();
    this.places.clear();
  }

  /** The server's requests still waiting on the panel's answer, by their JSON id. */
  pendingRequests(): string[] {
    return this.pending.keys();
  }

  /** The folder the server named for a thread, where its air-gap level is read; null when unknown. */
  placeOf(threadId: string): string | null {
    return this.places.get(threadId) ?? null;
  }

  /** One line the child wrote on stdout. A server request is remembered until it is answered or resolved, and the panel gets it with its `arrival` (waiting.ts). */
  fromServer(line: string): FromServer | null {
    if (line.trim() === "") return null;
    let value: unknown;
    try {
      value = JSON.parse(line);
    } catch {
      return { protocolError: line };
    }
    if (!isObject(value)) return { protocolError: line };
    const method = typeof value.method === "string" ? value.method : undefined;
    const hasId = "id" in value;
    if (method === undefined && !(hasId && ("result" in value || "error" in value))) return { protocolError: line };
    const place = threadPlace(value);
    if (
      (place && !this.places.has(place.thread) && this.places.size >= MAX_PLACES) ||
      (method !== undefined && hasId && this.pending.size >= MAX_PENDING)
    ) {
      return { stateLimit: true };
    }
    if (place) this.places.set(place.thread, place.cwd);
    if (method !== undefined && hasId) {
      return { deliver: { ...value, arrival: this.pending.arrive(JSON.stringify(value.id), method, value.params) } };
    }
    this.pending.hear(value);
    return { deliver: value };
  }

  /**
   * For an answer that lets a host through, the thread whose request it answers, whose air-gap level decides
   * (null when the request names none); undefined for every other message.
   */
  hostAnswerThread(message: unknown): string | null | undefined {
    if (!isObject(message) || typeof message.method === "string" || !allowsHost(message.result)) return undefined;
    return this.pending.threadOf(JSON.stringify(message.id));
  }

  /**
   * One protocol message from the panel, vetted by the shared policy against this child's pending requests. An
   * answer has the form its request's method takes and says in `seen` which request its card showed; only a refusal goes
   * without (answers.ts). That is read here and not sent on. One that lets a host through is not sent while airgapped is on.
   */
  fromPanel(message: unknown, prompts: PromptSource): FromPanel {
    try {
      let bare = message;
      if (isObject(message) && typeof message.method !== "string" && "id" in message) {
        const { seen, ...answer } = message;
        const asking = this.hostAnswerThread(message);
        if (asking !== undefined && prompts.airgappedOn(asking)) throw new Error(stringsFor(env.language).approvalAirgapped);
        const refused = this.pending.refusal(JSON.stringify(message.id), answer, seen);
        if (refused) throw new Error(stringsFor(env.language)[refused]);
        bare = answer;
      }
      const waiting = new Set(this.pending.keys());
      const send = vetOutgoing(bare, waiting, prompts, this.policy);
      for (const key of this.pending.keys()) if (!waiting.has(key)) this.pending.delete(key);
      return { send };
    } catch (error) {
      return { refuse: refusal(error) };
    }
  }

  /** One account message from the panel to the host, held to the fields `desktopAccount` names. */
  account(message: unknown): { accept: JsonObject } | { refuse: Refusal } {
    try {
      return { accept: vetDesktopAccount(message, this.policy) };
    } catch (error) {
      return { refuse: refusal(error) };
    }
  }
}
