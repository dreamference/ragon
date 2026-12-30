// The composer (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §2.3): the text, its completion menus
// (`@` files through `fuzzyFileSearch`, `$` skills from `skills/list`, `/` commands), what Enter does
// (the window's preference), ↑ to walk back through earlier prompts, Esc to stop and Esc Esc to take
// the last message back, Enter and Esc on an open approval, images by Shift+drag or paste, the queue
// of follow-ups waiting for the running turn, and the model and effort picker. The logic is in
// composer.ts; this file is the component (named apart from it, for case-insensitive file systems).

import { useEffect, useRef, useState, type ClipboardEvent, type DragEvent, type KeyboardEvent, type ReactNode } from "react";

import { ringTooltip, type ContextCount } from "./contextRing";
import {
  BROWSER_MENTION, activeTrigger, applyCompletion, BROWSER_CHIP, browserCompletion, browserMentioned, type BrowserUse, effortChoices, effortWord, hasEffortLevels, enterSends, modelChipLabel, modelChipParts, type EnterBehaviour, matchCommands, matchSkills, mentionPath, modelEntries, slashSkills,
  THIRD_PARTY_ADAPTER_WARNING, type CommandContext, type ModelEntry, type PromptHistory, type SlashCommand, type Trigger,
} from "./composer";
import { outOfSight } from "./Kept";
import { Icon, type IconName } from "./icons";
import { acceptsPrediction } from "./suggestions";
import { keyAction, keyLabel, matches, shortcutLabel } from "./keymap";
import type { FuzzyFileSearchResult } from "./protocol/FuzzyFileSearchResult";
import type { Model } from "./protocol/v2/Model";
import type { QueuedSubmission } from "./protocol/v2/QueuedSubmission";
import type { SkillMetadata } from "./protocol/v2/SkillMetadata";
import { useDesktopText } from "./i18n/desktop";
import type { DesktopMessage } from "./i18n/desktopMessages";
import { FULL_ACCESS_AT_ON, NOT_ALLOWED_HERE } from "./store";

/** An attachment shown above the text: an Ask file still to upload, or a Work image by its path. */
/** A queued message as its row shows it: the words, other inputs by kind. */
function queuedText(item: QueuedSubmission): string {
  return item.input.map((input) => (input.type === "text" ? input.text : `[${input.type}]`)).join(" ");
}

export interface ComposerAttachment {
  id: number;
  name: string;
  preview: string | null;
  /** What hovering shows: the start of a long paste. */
  title?: string;
  /** Said on the chip: an image the served model cannot see (DESKTOP §16 B13). */
  warning?: string;
}

interface MenuEntry {
  key: string;
  label: string;
  detail: string;
  insert: string;
  command?: SlashCommand;
}

export interface ComposerProps {
  draft: string;
  setDraft: (text: string) => void;
  placeholder: string;
  /** The predicted next message (DESKTOP_PARITY_CLAUDE §4.6), shown in grey in the empty composer; Tab or → takes it. */
  prediction?: string | null;
  running: boolean;
  sending: boolean;
  enterBehaviour: EnterBehaviour;
  followUp: "steer" | "queue";
  queueOnly?: boolean;
  /** The folder `@` searches and paths are made relative to; null hides `@`. */
  root: string | null;
  /** Work only: `@Browser` is offered and named under the message; null in Ask (BROWSER_USE §10.3). */
  browser?: BrowserUse | null;
  context: CommandContext;
  contextCount?: ContextCount | null;
  history: PromptHistory;
  threadTexts: string[];
  attachments: ComposerAttachment[];
  onRemoveAttachment: (id: number) => void;
  queue: QueuedSubmission[];
  onSteerQueued: (item: QueuedSubmission) => void;
  onDropQueued: (item: QueuedSubmission) => void;
  /** A queued message's words changed, or the message moved up or down (DESKTOP_PARITY §4.5 item 22). */
  /** Rejects when the change is refused: the edit field then stays open with the edited words. */
  onEditQueued: (item: QueuedSubmission, text: string) => void | Promise<void>;
  onMoveQueued: (item: QueuedSubmission, by: -1 | 1) => void;
  approvalOpen: boolean;
  onApprovalKey: (key: "approve" | "decline") => void;
  onSend: (text: string, mode: "default" | "steer" | "queue") => void;
  onStop: () => void;
  onEditPrevious: () => void;
  onCommand: (command: SlashCommand) => void;
  onFiles: (files: File[], asImages: boolean) => void;
  onPaste: (event: ClipboardEvent<HTMLTextAreaElement>) => void;
  searchFiles: (query: string) => Promise<FuzzyFileSearchResult[]>;
  skills: SkillMetadata[];
  /** After the "+" menu: the hidden file input and, in Work, the permissions picker. */
  leading: ReactNode;
  /** Right of the model chip, before Send: the dictation button. */
  trailing?: ReactNode;
  /** Starts dictation, offered on the main button while there is nothing to send; null or absent keeps Send there. */
  onVoice?: (() => void) | null;
  /** "+ › Files and folders" and "+ › Work in a project"; null leaves the entry out. */
  onAttach: () => void;
  onWorkInProject: (() => void) | null;
  /** The incognito switch for the next question (Ask, nothing open); null when it does not apply. */
  incognito?: { on: boolean; toggle: () => void } | null;
  /** Installed plugins, listed under Plugins in the "+" menu. */
  plugins?: { id: string; label: string; onPick: () => void }[];
  models: Model[];
  model: string | null;
  effort: string | null;
  recentModels: string[];
  picker: "closed" | "open" | "recent";
  setPicker: (state: "closed" | "open" | "recent") => void;
  onPick: (model: string, effort: string | null) => void;
  /** Plan mode for the next turn; null when the server offers none. */
  plan: boolean | null;
  onTogglePlan: () => void;
  /** It is not known who is signed in: out of sight, and what is being written in it goes on after that (Kept.tsx). */
  away?: boolean;
}

const DOUBLE_ESCAPE_MS = 600;

export function Composer(props: ComposerProps) {
  const { text: desktopText, shared, locale } = useDesktopText();
  const send = shared("admin.ask.send");
  const stop = shared("admin.sidecars.sidecarsText.stop");
  const text = useRef<HTMLTextAreaElement>(null);
  const [trigger, setTrigger] = useState<Trigger | null>(null);
  const [entries, setEntries] = useState<MenuEntry[]>([]);
  const [highlight, setHighlight] = useState(0);
  /** The queued message being edited, and its words so far. */
  const [editingQueued, setEditingQueued] = useState<{ id: string; text: string } | null>(null);
  const lastEscape = useRef(0);
  const { draft, setDraft, root, browser, context, skills, searchFiles } = props;

  // The menu follows the word at the caret.
  useEffect(() => {
    if (!trigger) {
      setEntries([]);
      return;
    }
    let current = true;
    if (trigger.kind === "/") {
      setEntries([
        ...matchCommands(trigger.query, context).map((command) => ({
          key: command.name, label: `/${command.name}`, detail: command.args ? `${command.args} — ${command.description}` : command.description,
          insert: `/${command.name}`, command,
        })),
        // The enabled skills follow the commands, as in the Codex app; choosing one inserts `$name`.
        ...slashSkills(skills, trigger.query).map((skill) => ({
          key: `skill:${skill.path}`, label: `$${skill.name}`, detail: skill.shortDescription || skill.description, insert: `$${skill.name}`,
        })),
      ]);
    } else if (trigger.kind === "$") {
      setEntries(matchSkills(skills, trigger.query).slice(0, 12).map((skill) => ({
        key: skill.path, label: `$${skill.name}`, detail: skill.shortDescription || skill.description, insert: `$${skill.name}`,
      })));
    } else if (root || browser) {
      // `@Browser` comes first, and without a folder it is the only `@` entry.
      const browserEntries: MenuEntry[] = browser && browserCompletion(trigger.query)
        ? [{ key: "browser", label: BROWSER_MENTION, detail: desktopText("browserMentionDetail"), insert: BROWSER_MENTION }]
        : [];
      if (!root) {
        setEntries(browserEntries);
        return;
      }
      // Refresh the browser match now and keep the last file results until the search answers.
      setEntries((previous) => [
        ...browserEntries,
        ...previous.filter((entry) => entry.key !== "browser" && entry.insert.startsWith("@")),
      ]);
      const timer = setTimeout(() => {
        searchFiles(trigger.query).then((files) => {
          if (!current) return;
          setEntries([...browserEntries, ...files.slice(0, 12).map((file) => ({
            key: `${file.root}/${file.path}`, label: file.file_name, detail: file.path, insert: `@${mentionPath(root, `${file.root}/${file.path}`)}`,
          }))]);
        }).catch(() => current && setEntries(browserEntries));
      }, 120);
      return () => {
        current = false;
        clearTimeout(timer);
      };
    }
    setHighlight(0);
    return () => {
      current = false;
    };
  }, [trigger, context, skills, root, browser, searchFiles]);

  useEffect(() => setHighlight(0), [entries.length]);

  const follow = (value: string, caret: number) => {
    const found = activeTrigger(value, caret);
    setTrigger(found && (found.kind !== "@" || root || browser) ? found : null);
  };

  const choose = (entry: MenuEntry) => {
    if (!trigger) return;
    // A command with no words to take, or typed out in full, runs; otherwise its name is completed.
    if (entry.command && (!entry.command.args || trigger.query === entry.command.name)) {
      setTrigger(null);
      setDraft("");
      props.onCommand(entry.command);
      return;
    }
    const next = applyCompletion(draft, trigger, entry.insert);
    setDraft(next.text);
    setTrigger(null);
    requestAnimationFrame(() => {
      text.current?.focus();
      text.current?.setSelectionRange(next.caret, next.caret);
    });
  };

  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.nativeEvent.isComposing) return;
    const menuOpen = trigger !== null && entries.length > 0;
    if (!menuOpen && acceptsPrediction(event, draft, props.prediction ?? null)) {
      event.preventDefault();
      setDraft(props.prediction as string);
      return;
    }
    if (menuOpen) {
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        setHighlight((index) => (index + (event.key === "ArrowDown" ? 1 : entries.length - 1)) % entries.length);
        return;
      }
      if (event.key === "Enter" || event.key === "Tab") {
        event.preventDefault();
        choose(entries[highlight] ?? entries[0]);
        return;
      }
      if (event.key === "Escape") {
        event.preventDefault();
        setTrigger(null);
        return;
      }
    }
    // An open approval takes Enter and Esc while there is nothing typed.
    if (props.approvalOpen && !draft.trim()) {
      if (matches(event, keyAction("approve")) && event.key === "Enter") {
        event.preventDefault();
        props.onApprovalKey("approve");
        return;
      }
      if (matches(event, keyAction("decline"))) {
        event.preventDefault();
        props.onApprovalKey("decline");
        return;
      }
    }
    // `send` is Enter in the table; the preference decides which modifiers go with it (enterSends).
    if (event.key === keyAction("send").keys[0] && enterSends(event, props.enterBehaviour, draft)) {
      event.preventDefault();
      props.onSend(draft, "default");
      return;
    }
    if (matches(event, keyAction("restorePrompt")) && (!draft || props.history.walking) && caretAtStart(text.current)) {
      const older = props.history.older(draft, props.threadTexts);
      if (older !== null) {
        event.preventDefault();
        setDraft(older);
      }
      return;
    }
    if (matches(event, keyAction("nextPrompt")) && props.history.walking && caretAtEnd(text.current)) {
      const newer = props.history.newer(props.threadTexts);
      if (newer !== null) {
        event.preventDefault();
        setDraft(newer);
      }
      return;
    }
    if (matches(event, keyAction("stopTurn"))) {
      if (props.running) {
        event.preventDefault();
        props.onStop();
        return;
      }
      // Esc Esc on an empty composer: take the last message back to edit it.
      const now = Date.now();
      if (!draft.trim() && now - lastEscape.current < DOUBLE_ESCAPE_MS && keyAction("editPrevious").keys.includes("Escape Escape")) {
        lastEscape.current = 0;
        event.preventDefault();
        props.onEditPrevious();
        return;
      }
      lastEscape.current = now;
    }
  };

  const onDrop = (event: DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    const files = Array.from(event.dataTransfer?.files ?? []);
    if (files.length) props.onFiles(files, event.shiftKey);
  };

  const sendLabel = props.running ? desktopText(props.followUp === "queue" ? "queue" : "steer") : send;
  const newLine = (key: string) => desktopText("forNewLine").replace("{key}", key);
  const enterHint = props.enterBehaviour === "ctrlEnter" || (props.enterBehaviour === "multiline" && draft.includes("\n")) ? `${keyLabel("Ctrl+Enter", "composer")}; ${newLine("Enter")}` : `Enter; ${newLine(shortcutLabel("newLine"))}`;
  const menuOpen = trigger !== null && entries.length > 0;
  const voice = !props.sending && !draft.trim() && props.attachments.length === 0 ? props.onVoice ?? null : null;

  return (
    <footer className="composer" {...(props.away ? outOfSight : {})}>
      {props.queue.length > 0 ? (
        <div className="queue" aria-label={desktopText("queuedFollowUps")}>
          {props.queue.map((item, index) => (
            <div key={item.id} className="queued">
              <Icon name="clock" size={14} />
              {editingQueued?.id === item.id ? (
                <textarea className="queued-edit" rows={1} value={editingQueued.text} aria-label={desktopText("queuedMessage")} autoFocus
                  onChange={(event) => setEditingQueued({ id: item.id, text: event.target.value })}
                  onKeyDown={(event) => {
                    if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) {
                      event.preventDefault();
                      const edited = editingQueued;
                      Promise.resolve(props.onEditQueued(item, edited.text)).then(
                        () => setEditingQueued((now) => (now?.id === item.id ? null : now)),
                        () => undefined,
                      );
                    } else if (event.key === "Escape") {
                      event.preventDefault();
                      event.stopPropagation();
                      setEditingQueued(null);
                    }
                  }}
                  onBlur={() => { if (!props.away) setEditingQueued(null); }} />
              ) : (
                <span className="queued-text">{queuedText(item)}</span>
              )}
              <button className="icon" aria-label={desktopText("editQueued")} title={desktopText("editQueuedHint")} onMouseDown={(event) => event.preventDefault()}
                onClick={() => setEditingQueued(editingQueued?.id === item.id ? null : { id: item.id, text: item.input.filter((input) => input.type === "text").map((input) => (input.type === "text" ? input.text : "")).join("\n") })}><Icon name="pencil" size={14} /></button>
              <button className="icon" aria-label={desktopText("moveUp")} title={desktopText("earlierInQueue")} disabled={index === 0} onClick={() => props.onMoveQueued(item, -1)}><Icon name="arrowUp" size={14} /></button>
              <button className="icon" aria-label={desktopText("moveDown")} title={desktopText("laterInQueue")} disabled={index === props.queue.length - 1} onClick={() => props.onMoveQueued(item, 1)}><Icon name="arrowDown" size={14} /></button>
              {!props.queueOnly ? <button className="link-button" onClick={() => props.onSteerQueued(item)} title={desktopText("steerNowHint")}>{desktopText("steerNow")}</button> : null}
              <button className="icon" aria-label={desktopText("removeQueued")} onClick={() => props.onDropQueued(item)}><Icon name="x" size={14} /></button>
            </div>
          ))}
        </div>
      ) : null}
      <div className="composer-card" onDragOver={(event) => event.preventDefault()} onDrop={onDrop}>
        {menuOpen ? (
          <ul className="completions" role="listbox" aria-label={trigger?.kind === "/" ? "Commands" : trigger?.kind === "$" ? "Skills" : "Files"}>
            {entries.map((entry, index) => (
              <li key={entry.key} role="option" aria-selected={index === highlight} className={index === highlight ? "selected" : ""}
                onMouseDown={(event) => { event.preventDefault(); choose(entry); }} onMouseEnter={() => setHighlight(index)}>
                <span className="completion-label">{entry.label}</span>
                <span className="completion-detail">{entry.detail}</span>
              </li>
            ))}
          </ul>
        ) : null}
        {props.attachments.length > 0 ? (
          <div className="attachments">
            {props.attachments.map((item) => (
              <span key={item.id} className={`attachment${item.warning ? " unseen" : ""}`} title={item.warning ?? item.title}>
                {item.preview ? <img src={item.preview} alt="" /> : null}
                <span className="attachment-name">{item.name}</span>
                {item.warning ? <span className="attachment-warning" role="note">Text-only model: not seen</span> : null}
                <button className="icon" aria-label={`Remove ${item.name}`} onClick={() => props.onRemoveAttachment(item.id)}><Icon name="x" size={14} /></button>
              </span>
            ))}
          </div>
        ) : null}
        {browser && browserMentioned(draft) ? (
          <div className={`browser-chip ${browser}`} role="status">
            <Icon name="globe" size={14} />
            <span>{desktopText(BROWSER_CHIP[browser])}</span>
          </div>
        ) : null}
        <textarea ref={text} value={draft} rows={3} onPaste={props.onPaste} aria-label={desktopText("message")}
          placeholder={props.prediction && !draft ? `${props.prediction}   (Tab to use)` : props.placeholder}
          onChange={(event) => {
            props.history.reset();
            setDraft(event.target.value);
            follow(event.target.value, event.target.selectionStart ?? event.target.value.length);
          }}
          onSelect={(event) => follow(event.currentTarget.value, event.currentTarget.selectionStart ?? 0)}
          onBlur={() => setTimeout(() => setTrigger(null), 150)}
          onKeyDown={onKeyDown} />
        <div className="composer-actions">
          <AddMenu onAttach={props.onAttach} onWorkInProject={props.onWorkInProject} incognito={props.incognito ?? null} plan={props.plan} onTogglePlan={props.onTogglePlan} plugins={props.plugins ?? []} />
          {props.leading}
          <span className="spacer" />
          <ModelPicker {...props} />
          <ContextRing count={props.contextCount ?? null} />
          {props.trailing}
          {props.running ? <button className="round stop" onClick={props.onStop} title={`${stop} (Esc)`} aria-label={stop}><Icon name="square" size={14} /></button> : null}
          {props.running ? (
            <>
              <button className="steer" disabled={props.sending} title={`${sendLabel} (${enterHint})`} onClick={() => props.onSend(draft, "default")}>{props.sending ? desktopText("sending") : sendLabel}</button>
              {!props.queueOnly ? <button className="link-button other-follow-up" disabled={props.sending} onClick={() => props.onSend(draft, props.followUp === "queue" ? "steer" : "queue")}
                title={desktopText(props.followUp === "queue" ? "steerInstead" : "queueInstead")}>{desktopText(props.followUp === "queue" ? "steer" : "queue").toLocaleLowerCase(locale ?? "en")}</button> : null}
            </>
          ) : voice ? (
            <button className="round primary send" onClick={voice} title={desktopText("speakHint")} aria-label={desktopText("startDictation")}><Icon name="audioLines" size={16} /></button>
          ) : (
            <button className="round primary send" disabled={props.sending} onClick={() => props.onSend(draft, "default")} title={`${send} (${enterHint})`} aria-label={props.sending ? desktopText("sending") : send}><Icon name="arrowUp" size={16} /></button>
          )}
        </div>
      </div>
    </footer>
  );
}

function caretAtStart(element: HTMLTextAreaElement | null): boolean {
  if (!element) return true;
  return element.selectionStart === element.selectionEnd && !element.value.slice(0, element.selectionStart).includes("\n");
}

function caretAtEnd(element: HTMLTextAreaElement | null): boolean {
  if (!element) return true;
  return element.selectionStart === element.selectionEnd && !element.value.slice(element.selectionEnd).includes("\n");
}

/** The ring beside the model chip: used/limit of the window for the next prompt; the draft is recounted after a typing pause. */
export function ContextRing({ count }: { count: ContextCount | null }) {
  if (!count) return null;
  const radius = 7;
  const circumference = 2 * Math.PI * radius;
  const tip = ringTooltip(count);
  return (
    <span className={`context-ring ${count.level}`} role="img" aria-label={`Context ${count.percent}% used`} title={tip}>
      <svg width="18" height="18" viewBox="0 0 18 18" aria-hidden="true">
        <circle cx="9" cy="9" r={radius} className="ring-track" fill="none" strokeWidth="2" />
        <circle cx="9" cy="9" r={radius} className="ring-fill" fill="none" strokeWidth="2" strokeLinecap="round" transform="rotate(-90 9 9)"
          strokeDasharray={circumference} strokeDashoffset={circumference * (1 - count.percent / 100)} />
      </svg>
    </span>
  );
}

/**
 * The model chip and its menu: the served base, the adapters on it (ADAPTERS §11.2) and the efforts
 * the chosen one allows (Ctrl+Shift+M; Alt+M for recent ones). The chip and the recent rows keep the
 * full display name, whose "(third-party)" marks an adapter there too.
 */
export function ModelPicker(props: Pick<ComposerProps, "models" | "model" | "effort" | "recentModels" | "picker" | "setPicker" | "onPick">) {
  const current = props.models.find((model) => model.id === props.model || model.model === props.model) ?? props.models[0] ?? null;
  const { efforts, preferred } = effortChoices(current);
  const { text } = useDesktopText();
  const label = modelChipLabel(current, props.model, props.effort);
  const [name, inUse] = modelChipParts(current, props.model, props.effort);
  const entries = modelEntries(props.models);
  const adapters = entries.filter((entry) => entry.adapter);
  const recent = props.recentModels
    .map((id) => entries.find((entry) => entry.model.id === id))
    .filter((entry): entry is ModelEntry => Boolean(entry));
  const chip = useRef<HTMLButtonElement>(null);
  // The row that has the keyboard goes with the menu: it is handed back to the chip that opened it.
  const close = () => {
    props.setPicker("closed");
    chip.current?.focus();
  };
  const pick = (model: string, chosen: string | null) => {
    props.onPick(model, chosen);
    chip.current?.focus();
  };
  const row = (entry: ModelEntry) => (
    <button key={entry.model.id} role="menuitemradio" aria-checked={entry.model.id === current?.id} autoFocus={props.picker === "open" && entry.model.id === current?.id}
      title={[entry.thirdParty ? THIRD_PARTY_ADAPTER_WARNING : "", entry.model.description].filter(Boolean).join("\n") || undefined} onClick={() => pick(entry.model.id, props.effort)}>
      <span className="picker-text">
        <span className="picker-name">{entry.label}{entry.thirdParty ? <span className="picker-badge">third-party</span> : null}</span>
      </span>
      <PickerCheck on={entry.model.id === current?.id} />
    </button>
  );
  return (
    <span className="picker-anchor">
      <button ref={chip} className="chip model-chip" aria-label={`${text("modelAndEffort")}: ${label}`} title={`${text("modelAndEffort")} (${shortcutLabel("modelPicker")})`} aria-haspopup="menu" aria-expanded={props.picker !== "closed"}
        onClick={() => props.setPicker(props.picker === "closed" ? "open" : "closed")}>
        <span className="chip-label"><span className="model-name">{name}</span>{inUse ? <> <span className="model-effort">{inUse}</span></> : null}</span><Icon name="chevronDown" size={12} />
      </button>
      {props.picker !== "closed" ? (
        <div className="picker model-menu" role="menu" aria-label={text("modelAndEffort")} onKeyDown={(event) => event.key === "Escape" && close()}>
          {props.picker === "recent" && recent.length > 0 ? (
            <>
              <h3>Recent</h3>
              {recent.map(({ model, thirdParty }) => (
                <button key={`recent-${model.id}`} role="menuitemradio" aria-checked={model.id === current?.id} autoFocus={model.id === recent[0].model.id}
                  title={thirdParty ? THIRD_PARTY_ADAPTER_WARNING : undefined} onClick={() => pick(model.id, props.effort)}>{model.displayName || model.id}<PickerCheck on={model.id === current?.id} /></button>
              ))}
            </>
          ) : null}
          <h3>{adapters.length > 0 ? "Base" : text("selectModel")}</h3>
          {props.models.length === 0 ? <p className="empty small">The model server lists no models.</p> : null}
          {entries.filter((entry) => !entry.adapter).map(row)}
          {adapters.length > 0 ? <h3>Adapters</h3> : null}
          {adapters.map(row)}
          {hasEffortLevels(current) ? (
            <>
              <h3>Reasoning effort</h3>
              {efforts.map((effort) => (
                <button key={effort} role="menuitemradio" aria-checked={(props.effort ?? preferred) === effort}
                  onClick={() => current && pick(current.id, effort)}>{effortWord(effort)}{effort === preferred ? " (default)" : ""}<PickerCheck on={(props.effort ?? preferred) === effort} /></button>
              ))}
            </>
          ) : null}
        </div>
      ) : null}
    </span>
  );
}

/**
 * The "+" button (APP_UI_MATCH R7): an Add group (Files and folders, Work in a project, Plan mode)
 * and a Plugins group, in a menu. Goal and Sketch join once those exist.
 */
export function AddMenu(props: { onAttach: () => void; onWorkInProject: (() => void) | null; incognito: { on: boolean; toggle: () => void } | null; plan: boolean | null; onTogglePlan: () => void; plugins: { id: string; label: string; onPick: () => void }[] }) {
  const [open, setOpen] = useState(false);
  const { text, locale } = useDesktopText();
  /** English spells the state out; elsewhere the check mark and `aria-checked` say it. */
  const on = (locale ?? "en") === "en" ? " (on)" : "";
  const pick = (action: () => void) => () => { setOpen(false); action(); };
  return (
    <span className="picker-anchor add-anchor">
      <button className="icon attach add-button" aria-label={text("add")} title={text("addFilesAndMore")} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(!open)}><Icon name="plus" size={18} /></button>
      {open ? (
        <div className="picker add-menu" role="menu" aria-label={text("add")} onKeyDown={(event) => event.key === "Escape" && setOpen(false)}>
          <button role="menuitem" autoFocus onClick={pick(props.onAttach)}><Icon name="paperclip" />{text("filesAndFolders")}</button>
          {props.onWorkInProject ? <button role="menuitem" onClick={pick(props.onWorkInProject)}><Icon name="folder" />{text("workInProject")}</button> : null}
          {props.plan !== null ? <button role="menuitemcheckbox" aria-checked={props.plan} onClick={pick(props.onTogglePlan)}><Icon name="listChecks" />{text("planMode")}{props.plan ? on : ""}<PickerCheck on={props.plan} /></button> : null}
          {props.incognito ? <button role="menuitemcheckbox" aria-checked={props.incognito.on} title={text("temporaryChatHint")} onClick={pick(props.incognito.toggle)}><Icon name="eyeOff" />{text("temporaryChat")}{props.incognito.on ? on : ""}<PickerCheck on={props.incognito.on} /></button> : null}
          {props.plugins.length > 0 ? (
            <>
              <h3>Plugins</h3>
              {props.plugins.map((plugin) => <button key={plugin.id} role="menuitem" onClick={pick(plugin.onPick)}><Icon name="plug" />{plugin.label}</button>)}
            </>
          ) : null}
        </div>
      ) : null}
    </span>
  );
}

/** The mark on a picker's chosen row, at its right end; the row itself stays unfilled. */
export function PickerCheck({ on }: { on: boolean }) {
  return on ? <span className="picker-check"><Icon name="check" /></span> : null;
}

/** One icon per permission row, by the profile it runs under (store.ts permissionChoices). */
const PERMISSION_ICONS: Record<string, IconName> = { ":workspace": "hand", ":approve-for-me": "shield", ":danger-full-access": "alert", ":read-only": "eye" };

/** Each row's name and line, by the same profile; a row not listed here keeps the words it came with. */
const PERMISSION_TEXT: Record<string, [DesktopMessage, DesktopMessage]> = {
  ":workspace": ["askForApproval", "askForApprovalHint"], ":approve-for-me": ["approveForMe", "approveForMeHint"],
  ":danger-full-access": ["fullAccess", "fullAccessHint"], ":read-only": ["readOnly", "readOnlyHint"],
};

const REASON_TEXT: Record<string, DesktopMessage> = { [NOT_ALLOWED_HERE]: "refusedByMachine", [FULL_ACCESS_AT_ON]: "refusedAirgapped" };

/** A permission row's name, line and refusal in the chosen language. */
export function permissionText(choice: { id: string; label: string; detail: string; reason: string | null }, text: (key: DesktopMessage) => string) {
  const known = PERMISSION_TEXT[choice.id];
  const reason = choice.reason && REASON_TEXT[choice.reason] ? text(REASON_TEXT[choice.reason]) : choice.reason;
  return { label: known ? text(known[0]) : choice.label, reason, detail: reason ?? (known ? text(known[1]) : choice.detail) };
}

/** The permission picker (APP_UI_MATCH R5): a heading, Learn more at its right end, Codex's three names each with a line. */
export function PermissionPicker(props: { choices: { id: string; label: string; detail: string; disabled: boolean; reason: string | null; warning?: boolean }[]; value: string; onChange: (id: string) => void; onLearn: () => void }) {
  const [open, setOpen] = useState(false);
  const { text } = useDesktopText();
  const current = props.choices.find((choice) => choice.id === props.value) ?? props.choices[0];
  return (
    <span className="picker-anchor permission-anchor">
      <button className={`chip permission-chip${current?.warning ? " warning" : ""}`} aria-label={`${text("changePermissions")}: ${current ? permissionText(current, text).label : ""}`} title={text("changePermissions")} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Icon name={PERMISSION_ICONS[current?.id ?? ""] ?? "shield"} size={16} /><span className="chip-label">{current ? permissionText(current, text).label : null}</span><Icon name="chevronDown" size={12} />
      </button>
      {open ? (
        <div className="picker permission-menu" role="menu" aria-label={text("changePermissions")} onKeyDown={(event) => event.key === "Escape" && setOpen(false)}>
          <div className="permission-head" role="presentation">
            <h3>{text("whatMayAgentDo")}</h3>
            <button className="link-button" role="menuitem" onClick={() => { setOpen(false); props.onLearn(); }}>{text("learnMore")}</button>
          </div>
          {props.choices.map((choice) => (
            <button key={choice.id} role="menuitemradio" aria-checked={choice.id === props.value} disabled={choice.disabled} title={permissionText(choice, text).reason ?? undefined}
              className={choice.warning ? "warning" : undefined} onClick={() => { setOpen(false); props.onChange(choice.id); }}>
              <Icon name={PERMISSION_ICONS[choice.id] ?? "shield"} />
              <span className="picker-text">
                <span className="picker-name">{permissionText(choice, text).label}</span>
                <span className="picker-detail">{permissionText(choice, text).detail}</span>
              </span>
              <PickerCheck on={choice.id === props.value} />
            </button>
          ))}
        </div>
      ) : null}
    </span>
  );
}
