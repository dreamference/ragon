// The extension host's filter between the Ragon panel and its `ragon app-server` child
// (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §3.4): every frame, both ways, goes through the shared
// policy module (desktop/shared/policy.ts), the one the desktop app's main process uses, which
// compiles in `ragon-rs/web/policy.json`, the file `ragon web` enforces. The panel's requests are
// vetted by `vetOutgoing`; an answer goes only to a request the server is still waiting on; a thread
// opener loses the dropped thread fields; what is refused at `/airgapped on` is refused here too.
// A refusal is answered the way the desktop app answers it (`{ __ragonFailed: message }`).
// The editor supplies its display language for panel messages.

import path from "node:path";
import { isDeepStrictEqual } from "node:util";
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

/** How many ids of one child are remembered; after that each answer has to say which request it saw. */
const MAX_USED = 65_536;

/** A request of the server that waits for an answer. */
interface Asked {
  method: string;
  params: unknown;
  /** Its id had another request before. */
  reused: boolean;
}

function sameRequest(request: Asked, method: unknown, params: unknown): boolean {
  return request.method === method && isDeepStrictEqual(request.params, params);
}

/** Whether an answer only refuses, which no request can be harmed by. */
function refuses(answer: JsonObject): boolean {
  if (!("result" in answer)) return true;
  const decision = isObject(answer.result) ? answer.result.decision : undefined;
  return ["decline", "cancel", "denied", "abort"].includes(decision as string);
}

/**
 * The filter of one `ragon app-server` child: the server's requests still waiting on an answer and
 * the folder of each thread the server named. A new child starts with a new filter (`reset`).
 */
export class PolicyFilter {
  private readonly pending = new Map<string, Asked>();
  /** The ids that waited when a child ended; their cards may still be open. */
  private readonly left = new Set<string>();
  /** The ids that have had a request: a card that does not say which it saw could be an older one's. */
  private readonly used = new Set<string>();
  private readonly places = new Map<string, string>();

  constructor(private readonly policy: Policy = POLICY) {}

  /** Forgets every pending request and thread folder: the child exited or a new one started. */
  reset(): void {
    // The next child counts its ids from the start: only the cards still open can be taken for its own.
    this.used.clear();
    for (const key of this.pending.keys()) this.left.add(key);
    this.pending.clear();
    this.places.clear();
  }

  /** The server's requests still waiting on the panel's answer, by their JSON id. */
  pendingRequests(): string[] {
    return [...this.pending.keys()];
  }

  /** The folder the server named for a thread, where its air-gap level is read; null when unknown. */
  placeOf(threadId: string): string | null {
    return this.places.get(threadId) ?? null;
  }

  /** One line the child wrote on stdout. A server request is remembered until it is answered or resolved. */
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
    if (method !== undefined && hasId) this.ask(JSON.stringify(value.id), method, value.params);
    if (method === "serverRequest/resolved" && !hasId && isObject(value.params) && "requestId" in value.params) {
      // Answered elsewhere, or ended with its turn: it takes no answer any more.
      this.pending.delete(JSON.stringify(value.params.requestId));
    }
    return { deliver: value };
  }

  /** A newer request under an id ends the one before it, whatever kind it is; the same one sent again is still the same. */
  private ask(key: string, method: string, params: unknown): void {
    const before = this.pending.get(key);
    if (before && sameRequest(before, method, params)) return;
    const reused = this.used.has(key) || this.left.has(key) || this.used.size >= MAX_USED;
    if (!reused) this.used.add(key);
    this.pending.set(key, { method, params, reused });
  }

  /**
   * One protocol message from the panel, vetted by the shared policy against this child's pending requests. An
   * answer may say in `seen` which request its card showed; that is read here and not sent on.
   */
  fromPanel(message: unknown, prompts: PromptSource): FromPanel {
    try {
      let bare = message;
      if (isObject(message) && typeof message.method !== "string" && "id" in message) {
        const { seen, ...answer } = message;
        const request = this.pending.get(JSON.stringify(message.id));
        if (request && !refuses(answer) && !(seen === undefined ? !request.reused : isObject(seen) && sameRequest(request, seen.method, seen.params))) {
          throw new Error(stringsFor(env.language).approvalReplaced);
        }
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
