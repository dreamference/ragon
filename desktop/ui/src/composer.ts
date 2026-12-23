// The composer's logic (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §2.3), kept out of the
// component so it tests without a window: which completion menu the caret is in (`@` files, `$`
// skills, `/` commands), what choosing an entry writes back, the slash commands and what each needs,
// the prompt history ↑ walks, what Enter does, and the answers Enter and Esc give an open approval.

import type { ServerRequest } from "./protocol/ServerRequest";
import type { Model } from "./protocol/v2/Model";
import type { SkillMetadata } from "./protocol/v2/SkillMetadata";
import type { UserInput } from "./protocol/v2/UserInput";
import type { ThreadView } from "./store";
import { isContextText } from "./projects";

export type TriggerKind = "@" | "$" | "/";

/** The word being completed: its kind, what follows the sigil, and where it sits in the text. */
export interface Trigger {
  kind: TriggerKind;
  query: string;
  start: number;
  end: number;
}

/**
 * The completion the caret is in, if any: `@` and `$` start a word anywhere, `/` only at the very
 * start of the message (as in the TUI). The word runs from the sigil to the caret, with no space.
 */
export function activeTrigger(text: string, caret: number): Trigger | null {
  let start = caret;
  while (start > 0 && !/\s/.test(text[start - 1])) start--;
  const word = text.slice(start, caret);
  const kind = word[0] as TriggerKind | undefined;
  if (kind !== "@" && kind !== "$" && kind !== "/") return null;
  if (kind === "/" && (start !== 0 || word.slice(1).includes("/"))) return null;
  let end = caret;
  while (end < text.length && !/\s/.test(text[end])) end++;
  return { kind, query: word.slice(1), start, end };
}

/** The text with the trigger's word replaced by `insertion` and a space after it, and where the caret goes. */
export function applyCompletion(text: string, trigger: Trigger, insertion: string): { text: string; caret: number } {
  const before = text.slice(0, trigger.start);
  const after = text.slice(trigger.end).replace(/^\s*/, "");
  const inserted = `${insertion} `;
  return { text: `${before}${inserted}${after}`, caret: before.length + inserted.length };
}

/** A path as the agent should read it: relative to the thread's folder when it is inside it. */
export function mentionPath(root: string, path: string): string {
  const base = root.replace(/[\\/]+$/, "");
  const full = path.startsWith("/") || /^[A-Za-z]:[\\/]/.test(path) ? path : `${base}/${path}`;
  const relative = full.startsWith(`${base}/`) ? full.slice(base.length + 1) : full;
  return /\s/.test(relative) ? `"${relative}"` : relative;
}

/** The mention that turns browser use on for a chat (BROWSER_USE §4.5, §10.3). Work only. */
export const BROWSER_MENTION = "@Browser";

/** Whether the typed word after `@` is the start of "Browser", so the menu offers it. */
export function browserCompletion(query: string): boolean {
  return "browser".startsWith(query.toLowerCase());
}

/** Whether the message names the browser with `@Browser`, as a word of its own. */
export function browserMentioned(text: string): boolean {
  return /(^|\s)@browser(?![\w-])/i.test(text);
}

/**
 * What Work knows of browser use for the window: on (the agent has the tools); switchable (off in
 * the user's own settings: `@Browser` in a new chat turns it on for that chat); later (the same, but
 * a chat that is already open cannot gain it); off (an administrator's policy or a start-up flag
 * holds it off, and nothing here may change that). Ask never has it.
 */
export type BrowserUse = "on" | "switchable" | "later" | "off" | "needs-folder";

/** The state of the chip for the chat in front (`null`: a new one): see [`BrowserUse`]. */
export function browserState(on: boolean, switchable: boolean, thread: string | null, enabledChats: ReadonlySet<string>, sendsAsAsk = false): BrowserUse {
  if (sendsAsAsk) return "needs-folder";
  if (on || (thread !== null && enabledChats.has(thread))) return "on";
  if (!switchable) return "off";
  return thread === null ? "switchable" : "later";
}

/** The line under a message that names the browser: what the mention does here, in plain words. */
export function browserChipText(state: BrowserUse): string {
  switch (state) {
    case "needs-folder":
      return "Choose a folder for this Work chat to use @Browser.";
    case "on":
      return "Browser use is on for this chat: Ragon can work in a browser window of its own.";
    case "switchable":
      return "Browser use is off in Settings. Sending this message turns it on for this chat only: Ragon can then work in a browser window of its own.";
    case "later":
      return "Browser use is off in Settings, and this chat was started without it. Start a new chat with @Browser to turn it on there.";
    case "off":
      return "Your administrator's policy (or a start-up setting) blocks browser use, so @Browser cannot turn it on.";
  }
}

/** What the view a command runs in must offer. */
export type Needs = "thread" | "work" | "none";

export interface SlashCommand {
  name: string;
  /** Ragon's own words (the vendor's are its copy). */
  description: string;
  needs: Needs;
  /** Shown after the name in the menu when the command takes words. */
  args?: string;
}

/**
 * The commands of the TUI the app runs (DESKTOP_PARITY §2.3 row "Slash commands"), each through a
 * method the policy allows or a window action, plus Ragon's `/airgapped`. `/review`, `/goal`,
 * `/plan`, `/memories`, `/agents` and the other launcher commands come with the items that add
 * their methods or views.
 */
export const SLASH_COMMANDS: SlashCommand[] = [
  { name: "new", description: "Start a new chat", needs: "none" },
  { name: "fork", description: "Continue this conversation in a copy, leaving this one as it is", needs: "thread" },
  { name: "compact", description: "Summarise the conversation so far to free context", needs: "thread" },
  { name: "edit", description: "Take back the last message and edit it", needs: "thread" },
  { name: "rename", description: "Give this chat a name", needs: "thread", args: "<name>" },
  { name: "archive", description: "Archive this chat", needs: "thread" },
  { name: "model", description: "Choose the model and how hard it thinks", needs: "none" },
  { name: "goal", description: "Set the chat's goal (the agent works until it is met), or show it", needs: "thread", args: "[objective]" },
  { name: "plan", description: "Plan mode: the agent plans with you before it changes anything", needs: "none", args: "[what to plan]" },
  { name: "permissions", description: "Choose what the agent may do without asking", needs: "work" },
  { name: "status", description: "Show the model, permissions, folder and context use", needs: "none" },
  { name: "skills", description: "The skills this folder can use ($ inserts one)", needs: "none" },
  { name: "mention", description: "Insert a file from this folder (@ does the same)", needs: "work" },
  { name: "mcp", description: "The MCP servers and their tools; add one", needs: "none" },
  { name: "apps", description: "The apps (Gmail, Drive …) and whether each is on", needs: "none" },
  { name: "diff", description: "Show how this folder differs from its remote branch", needs: "work" },
  { name: "copy", description: "Copy the last answer", needs: "thread" },
  { name: "resume", description: "Find an earlier chat", needs: "none" },
  { name: "memories", description: "Turn memories off or on for this chat", needs: "thread", args: "[on|off]" },
  { name: "agents", description: "Show this chat's subagents, to open or stop them", needs: "thread" },
  { name: "night", description: "Night Shift: queue a task for tonight, or open Scheduled", needs: "none", args: "[add <task>]" },
  { name: "review", description: "Have the agent review the uncommitted changes, a branch, a commit, or what you ask", needs: "thread", args: "[base <branch> | commit <sha> | instructions]" },
  // DESKTOP §16 B4: the Codex app's other commands, each an action the window already has.
  { name: "side", description: "Ask a side question about this chat without adding to it", needs: "thread" },
  { name: "pin", description: "Pin this chat to the top of the list, or unpin it", needs: "thread" },
  { name: "pet", description: "Show or hide the pet", needs: "none" },
  { name: "project", description: "Choose or create a project for the next chat", needs: "none" },
  { name: "chat", description: "Start a chat with no project folder", needs: "none" },
  { name: "worktree", description: "Hand this chat off to a worktree of its own", needs: "work" },
  { name: "local", description: "Hand this chat back to the local checkout", needs: "work" },
  { name: "reasoning", description: "How hard the model thinks: show the choices, or set one", needs: "none", args: "[effort]" },
  { name: "plugins", description: "The plugins: install, remove, add a marketplace", needs: "none" },
  { name: "hooks", description: "The hooks: what runs when, and whether you trust each", needs: "none" },
  { name: "airgapped", description: "Show the air-gap level, or set the default for new chats", needs: "none", args: "[default off|on]" },
  { name: "advisor", description: "Ask the advisor node a question (when one is set up)", needs: "none", args: "<question>" },
  // DESKTOP §16 B38: Ragon's own prompt (init.ts).
  { name: "init", description: "Write a short AGENTS.md for this repository, or propose changes to the one it has", needs: "work", args: "[note]" },
];

export interface CommandContext {
  view: "ask" | "work";
  hasThread: boolean;
}

export function commandAvailable(command: SlashCommand, context: CommandContext): boolean {
  if (command.needs === "thread") return context.hasThread;
  if (command.needs === "work") return context.view === "work";
  return true;
}

/** The commands whose names start with `query`, then those that contain it, for the `/` menu. */
export function matchCommands(query: string, context: CommandContext): SlashCommand[] {
  const q = query.toLowerCase();
  const usable = SLASH_COMMANDS.filter((command) => commandAvailable(command, context));
  return [...usable.filter((c) => c.name.startsWith(q)), ...usable.filter((c) => !c.name.startsWith(q) && c.name.includes(q))];
}

/** A message that is a slash command, split into the command and its words; null for ordinary text. */
export function parseSlash(text: string): { command: SlashCommand; args: string } | null {
  const match = text.trim().match(/^\/([a-z-]+)(?:\s+([\s\S]*))?$/);
  if (!match) return null;
  const command = SLASH_COMMANDS.find((c) => c.name === match[1]);
  return command ? { command, args: (match[2] ?? "").trim() } : null;
}

/**
 * A message that is a `!` shell command, as the Codex app reads one: `!` first, then the command,
 * run in the user's own shell in the thread's folder (`thread/shellCommand`); null for anything
 * else, a bare `!` included. Allowed only while `/airgapped` is off: the policy refuses it at `on`.
 */
export function parseShell(text: string): string | null {
  const match = text.trim().match(/^!\s*([\s\S]+)$/);
  return match ? match[1].trim() : null;
}

/** The enabled skills in the `/` menu (DESKTOP §16 B4), after the commands: choosing one inserts `$name`. */
export function slashSkills(skills: SkillMetadata[], query: string, limit = 8): SkillMetadata[] {
  return matchSkills(skills.filter((skill) => skill.enabled), query).slice(0, limit);
}

/** Skills whose name or description matches, enabled ones first. */
export function matchSkills(skills: SkillMetadata[], query: string): SkillMetadata[] {
  const q = query.toLowerCase();
  return skills
    .filter((skill) => skill.name.toLowerCase().includes(q) || (!!q && skill.description.toLowerCase().includes(q)))
    .sort((a, b) => Number(b.enabled) - Number(a.enabled) || Number(!b.name.toLowerCase().startsWith(q)) - Number(!a.name.toLowerCase().startsWith(q)) || a.name.localeCompare(b.name));
}

/**
 * A turn's input from the composer: the text, a `skill` item for every `$name` that names a known
 * skill (as the TUI sends them, so the server loads its instructions), and each image by its path.
 */
export function composeInput(text: string, skills: SkillMetadata[], images: string[] = []): UserInput[] {
  const inputs: UserInput[] = text.trim() ? [{ type: "text", text, text_elements: [] }] : [];
  const named = new Set<string>();
  for (const match of text.matchAll(/(?:^|\s)\$([A-Za-z0-9_.:-]+)/g)) named.add(match[1]);
  for (const name of named) {
    // `$deploy.` at the end of a sentence: the stop is the sentence's unless a skill is named with it.
    const skill = skills.find((s) => s.name === name && s.enabled) ?? skills.find((s) => s.name === name.replace(/[.:-]+$/, "") && s.enabled);
    if (skill && !inputs.some((input) => input.type === "skill" && input.name === skill.name)) inputs.push({ type: "skill", name: skill.name, path: skill.path });
  }
  for (const path of images) inputs.push({ type: "localImage", path });
  return inputs;
}

/**
 * The prompts ↑ walks back through when the composer is empty, newest last: this window's own
 * sends first, then the shown thread's earlier messages it has not seen sent.
 */
export class PromptHistory {
  private readonly sent: string[] = [];
  private cursor: number | null = null;
  private stash = "";

  push(text: string): void {
    const value = text.trim();
    if (!value) return;
    if (this.sent[this.sent.length - 1] !== value) this.sent.push(value);
    if (this.sent.length > 100) this.sent.shift();
    this.cursor = null;
  }

  /** One step older; `draft` is what the composer holds now (kept for the walk back down). */
  older(draft: string, thread: string[] = []): string | null {
    const list = this.entries(thread);
    if (list.length === 0) return null;
    if (this.cursor === null) {
      this.stash = draft;
      this.cursor = list.length;
    }
    if (this.cursor === 0) return null;
    this.cursor--;
    return list[this.cursor];
  }

  /** One step newer, ending at the draft the walk started from. */
  newer(thread: string[] = []): string | null {
    if (this.cursor === null) return null;
    const list = this.entries(thread);
    this.cursor++;
    if (this.cursor >= list.length) {
      this.cursor = null;
      return this.stash;
    }
    return list[this.cursor];
  }

  /** The walk is over (the user typed). */
  reset(): void {
    this.cursor = null;
  }

  get walking(): boolean {
    return this.cursor !== null;
  }

  private entries(thread: string[]): string[] {
    const seen = new Set(this.sent);
    return [...thread.filter((text) => !seen.has(text)), ...this.sent];
  }
}

/** The text of every user message in a thread, oldest first. */
export function userTexts(view: ThreadView | null): string[] {
  if (!view) return [];
  const texts: string[] = [];
  for (const turn of view.turns) {
    for (const item of turn.items) {
      if (item.type !== "userMessage") continue;
      const text = item.content.map((input) => (input.type === "text" && !isContextText(input.text) ? input.text : "")).join("").trim();
      if (text) texts.push(text);
    }
  }
  return texts;
}

/** The last turn that carries a user message, which Esc Esc takes back, and that message's text. */
export function lastUserTurn(view: ThreadView | null): { turnId: string; text: string } | null {
  if (!view) return null;
  for (let index = view.turns.length - 1; index >= 0; index--) {
    const turn = view.turns[index];
    const message = turn.items.find((item) => item.type === "userMessage");
    if (message && message.type === "userMessage") {
      return { turnId: turn.id, text: message.content.map((input) => (input.type === "text" && !isContextText(input.text) ? input.text : "")).join("") };
    }
  }
  return null;
}

/** What Enter does in the composer under the window's preference: send, or a new line. */
export function enterSends(event: { key: string; shiftKey: boolean; ctrlKey: boolean; metaKey: boolean; altKey: boolean }, behaviour: EnterBehaviour, draft = ""): boolean {
  if (event.key !== "Enter" || event.altKey) return false;
  // "multiline" (DESKTOP §16 B22): Enter sends a one-line prompt; once it has several lines, Enter
  // adds another and Ctrl+Enter sends, as the Codex app's choice for multiline prompts.
  const chord = behaviour === "ctrlEnter" || (behaviour === "multiline" && draft.includes("\n"));
  if (chord) return event.ctrlKey || event.metaKey;
  return !event.shiftKey;
}

/** What Enter does in the composer (Settings › General). */
export type EnterBehaviour = "enter" | "ctrlEnter" | "multiline";

/** The reasoning efforts the model's catalog entry allows, and the one it uses by default. */
export function effortChoices(model: Model | null): { efforts: string[]; preferred: string | null } {
  if (!model) return { efforts: [], preferred: null };
  return { efforts: model.supportedReasoningEfforts.map((option) => option.reasoningEffort), preferred: model.defaultReasoningEffort };
}

/** True when the model allows a real choice of effort: some level other than "none" (an empty list, or only "none", means no reasoning levels, so nothing about effort is shown). */
export function hasEffortLevels(model: Model | null): boolean {
  return effortChoices(model).efforts.some((effort) => effort !== "none");
}

/** An effort's name as the chip shows it: "high" reads "High". */
export function effortWord(effort: string): string {
  return effort.charAt(0).toUpperCase() + effort.slice(1);
}

/**
 * The model chip's label (APP_UI_MATCH R6): the model, then the effort in use (the chosen one, else
 * the model's own default), as "model · Medium".
 */
export function modelChipLabel(model: Model | null, fallbackName: string | null, effort: string | null): string {
  return modelChipParts(model, fallbackName, effort).filter(Boolean).join(" · ");
}

/** The chip's two words apart, so the effort can be drawn quieter than the model: the model, then the effort or null. */
export function modelChipParts(model: Model | null, fallbackName: string | null, effort: string | null): [string, string | null] {
  const used = hasEffortLevels(model) ? effort ?? effortChoices(model).preferred : null;
  return [model?.displayName || fallbackName || "model", used ? effortWord(used) : null];
}

/** What the picker says about a third-party adapter: the line `/adapter` prints (ragon-rs/src/adapter.rs). */
export const THIRD_PARTY_ADAPTER_WARNING = "Third-party adapter: not signed by Dreamference; what it answers is its publisher's, not Ragon's.";

/** How the launcher marks an adapter not signed by Dreamference: `model/list` has no trust field, only the display name. */
const THIRD_PARTY_SUFFIX = " (third-party)";

/** A row of the model picker: `label` is an adapter's own name, without the base's name or the third-party mark. */
export interface ModelEntry {
  model: Model;
  label: string;
  adapter: boolean;
  thirdParty: boolean;
}

/**
 * The picker's rows from `model/list`, in its order (ADAPTERS §11.2). An adapter's id is
 * `<base>+<name>` for a base the list also holds, and its display name "<base label> · <name>".
 */
export function modelEntries(models: Model[]): ModelEntry[] {
  const ids = new Set(models.map((model) => model.id));
  return models.map((model) => {
    const plus = model.id.indexOf("+");
    if (plus <= 0 || !ids.has(model.id.slice(0, plus))) return { model, label: model.displayName || model.id, adapter: false, thirdParty: false };
    const thirdParty = model.displayName.endsWith(THIRD_PARTY_SUFFIX);
    const unmarked = thirdParty ? model.displayName.slice(0, -THIRD_PARTY_SUFFIX.length) : model.displayName;
    const dot = unmarked.indexOf(" · ");
    const name = (dot < 0 ? unmarked : unmarked.slice(dot + 3)).trim();
    return { model, label: name || model.id.slice(plus + 1), adapter: true, thirdParty };
  });
}

/** The effort sent with a turn: the chosen one if this model allows it, else none (the model's default). */
export function effortFor(model: Model | null, chosen: string | null): string | null {
  if (!chosen || !model || !hasEffortLevels(model)) return null;
  return model.supportedReasoningEfforts.some((option) => option.reasoningEffort === chosen) ? chosen : null;
}

/**
 * The picker's list: `model/list` when it holds the served model, else the served model alone. An
 * app-server can answer another catalog than the one the launcher wrote for the model server (a
 * plain Codex `.codex/config.toml` in a trusted folder naming its own); a model from it is not served,
 * and choosing it would send a turn the server answers with 404. One model is served at a time.
 */
export function servedModels(models: Model[], served: string | null): Model[] {
  if (!served || models.some((model) => model.id === served || model.model === served)) return models;
  const base = models[0];
  const entry = { ...(base ?? { supportedReasoningEfforts: [], defaultReasoningEffort: null, description: "" }), id: served, model: served, displayName: served };
  return [entry as Model];
}

/** Whether `name` is a model the server serves now: the served model, or an entry of its list (an adapter). */
export function isServed(name: string, models: Model[], served: string | null): boolean {
  return name === served || servedModels(models, served).some((model) => model.id === name || model.model === name);
}

/**
 * The model a turn names, or null to keep the thread's own: the user's choice while it is served;
 * else the served model when the choice or the thread's model is one the server no longer serves (a
 * thread started before a model switch, a choice made in a stale picker). As Codex does when the
 * model a thread recorded is gone: it falls back to the one the server has.
 */
export function turnModel(choice: string | null, threadModel: string | null, models: Model[], served: string | null): string | null {
  if (choice && (isServed(choice, models, served) || !served)) return choice;
  if (!served) return null;
  if (choice) return served;
  return threadModel && !isServed(threadModel, models, served) ? served : null;
}

/** The one quiet line said when a thread's model is not served any more; null when it is. */
export function modelFallbackLine(threadModel: string | null, models: Model[], served: string | null): string | null {
  if (!served || !threadModel || isServed(threadModel, models, served)) return null;
  return `This chat was started with ${threadModel}; it now uses ${served}.`;
}

/**
 * A turn's error as the window says it: a 404 for a model the server does not serve (Codex's
 * "unexpected status 404 Not Found: … The model `X` does not exist …") is one plain sentence, never
 * the raw status line; any other error is its own message.
 */
export function turnErrorText(message: string): string {
  const missing = /^unexpected status 404\b[\s\S]*?The model [`'"]([^`'"]+)[`'"] does not exist/.exec(message);
  if (!missing) return message;
  return `The model server does not serve ${missing[1]}. Send again: the next message uses the model it serves.`;
}

/** `recent` with `model` moved to the front, at most five. */
export function rememberModel(recent: string[], model: string): string[] {
  return [model, ...recent.filter((entry) => entry !== model)].slice(0, 5);
}

/**
 * The answer Enter (approve) or Esc (decline) gives an open approval, by its kind; null for a
 * request the keys do not answer (a question needs its fields filled).
 */
export function keyAnswer(method: ServerRequest["method"], key: "approve" | "decline", params: Record<string, unknown> = {}): object | null {
  switch (method) {
    case "item/commandExecution/requestApproval":
    case "item/fileChange/requestApproval":
      return { decision: key === "approve" ? "accept" : "decline" };
    case "execCommandApproval":
    case "applyPatchApproval":
      return { decision: key === "approve" ? "approved" : { denied: { rejection: "declined in the app" } } };
    case "item/permissions/requestApproval": {
      if (key === "decline") return { permissions: {}, scope: "turn" };
      const requested = (params.permissions ?? {}) as Record<string, unknown>;
      return { permissions: Object.fromEntries(Object.entries(requested).filter(([, value]) => value !== null && value !== undefined)), scope: "turn" };
    }
    default:
      return null;
  }
}

/**
 * The collaboration mode a turn carries (`turn/start` `collaborationMode`). The server keeps a
 * thread's mode for the turns after it, and across a resume, so leaving Plan mode has to be said:
 * "default" ends it. null (a thread never in Plan mode) sends none.
 */
export function collaborationMode(mode: "default" | "plan" | null, model: string | null, effort: string | null): { mode: "plan" | "default"; settings: { model: string; reasoning_effort: string | null; developer_instructions: null } } | null {
  if (!mode || !model) return null;
  return { mode, settings: { model, reasoning_effort: effort, developer_instructions: null } };
}

/** The target `/review <args>` names: uncommitted changes, `base <branch>`, `commit <sha>`, or instructions of its own. */
export function reviewTarget(args: string): { type: "uncommittedChanges" } | { type: "baseBranch"; branch: string } | { type: "commit"; sha: string; title: string | null } | { type: "custom"; instructions: string } {
  const words = args.trim();
  if (!words) return { type: "uncommittedChanges" };
  const base = words.match(/^base\s+(\S+)$/);
  if (base) return { type: "baseBranch", branch: base[1] };
  const commit = words.match(/^commit\s+([0-9a-fA-F]{4,64})$/);
  if (commit) return { type: "commit", sha: commit[1], title: null };
  return { type: "custom", instructions: words };
}

/** A paste this long becomes an attachment (DESKTOP_PARITY_CLAUDE §4.6): characters, or lines. */
export const LONG_PASTE = { chars: 2_000, lines: 40 };

/** Whether pasted text is long enough to go in as an attachment rather than into the text. */
export function isLongPaste(text: string): boolean {
  // Lines counted as `pasteLabel` counts them: a final newline is not one more line.
  return text.length >= LONG_PASTE.chars || text.replace(/\n+$/, "").split("\n").length >= LONG_PASTE.lines;
}

/** A pasted text's chip: its lines, or its characters when it is one long line. */
export function pasteLabel(text: string): string {
  const lines = text.replace(/\n+$/, "").split("\n").length;
  return lines > 1 ? `Pasted text · ${lines} lines` : `Pasted text · ${text.length.toLocaleString("en")} characters`;
}

/**
 * A Work message with its pasted texts (Work writes no attachment into a project): each after the
 * words, as a fenced block long enough not to be closed by a fence inside it.
 */
export function withPastes(message: string, pastes: string[]): string {
  const blocks = pastes.map((text, index) => {
    let longest = 2;
    for (const match of text.matchAll(/`{3,}/g)) longest = Math.max(longest, match[0].length);
    const fence = "`".repeat(longest + 1);
    return `Pasted text ${index + 1}:\n${fence}\n${text.replace(/\n+$/, "")}\n${fence}`;
  });
  return [message.trim(), ...blocks].filter(Boolean).join("\n\n");
}
