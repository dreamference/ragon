// The composer while a turn runs, in every desktop language (tracker #939): the follow-up buttons, their
// hints and the queued messages. With no language (the switch off) every text is the English it always was.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Composer } from "./ComposerView";
import { PromptHistory } from "./composer";
import { adminLocales, type AdminLocale } from "./i18n";
import { DesktopLanguage } from "./i18n/desktop";
import { desktopMessages } from "./i18n/desktopMessages";
import type { QueuedSubmission } from "./protocol/v2/QueuedSubmission";

const noop = () => {};
const waiting = { id: "q1", input: [{ type: "text", text: "XYZZY", text_elements: [] }] } as unknown as QueuedSubmission;

function running(locale: AdminLocale | null, followUp: "queue" | "steer", sending = false): string {
  const composer = createElement(Composer, {
    contextCount: null, draft: "", setDraft: noop, placeholder: "", running: true, sending,
    enterBehaviour: "enter", followUp, root: null, context: { view: "work", hasThread: true },
    history: new PromptHistory(), threadTexts: [], attachments: [], onRemoveAttachment: noop,
    queue: [waiting], onSteerQueued: noop, onDropQueued: noop, onEditQueued: noop, onMoveQueued: noop,
    approvalOpen: false, onApprovalKey: noop, onSend: noop, onStop: noop, onEditPrevious: noop, onCommand: noop,
    onFiles: noop, onPaste: noop, searchFiles: async () => [], skills: [], leading: null,
    onAttach: noop, onWorkInProject: null, models: [], model: null, effort: "minimal", recentModels: [],
    picker: "closed", setPicker: noop, onPick: noop, plan: null, onTogglePlan: noop,
  });
  return renderToStaticMarkup(createElement(DesktopLanguage.Provider, { value: locale }, composer));
}

const queuedRow = ["queuedFollowUps", "editQueued", "editQueuedHint", "moveUp", "earlierInQueue", "moveDown", "laterInQueue", "steerNow", "steerNowHint", "removeQueued"] as const;

describe("the composer of a running turn", () => {
  it("keeps its English texts with no language", () => {
    const queue = running(null, "queue");
    expect(queue).toMatch(/title="Queue \(Enter; [^"]+ for a new line\)">Queue</);
    expect(queue).toContain('title="Send into the running turn instead">steer<');
    const steer = running(null, "steer");
    expect(steer).toMatch(/title="Steer \(Enter; [^"]+ for a new line\)">Steer</);
    expect(steer).toContain('title="Wait for the next turn instead">queue<');
    expect(running(null, "queue", true)).toContain(">Sending…<");
    for (const text of [
      'aria-label="Queued follow-ups"', 'aria-label="Edit the queued message" title="Edit (Enter keeps it, Esc leaves it as it was)"',
      'aria-label="Move up" title="Earlier in the queue"', 'aria-label="Move down" title="Later in the queue"',
      'title="Send it into the running turn now">steer now<', 'aria-label="Remove from the queue"',
    ]) expect(queue).toContain(text);
  });

  it.each(adminLocales.filter(code => code !== "en"))("speaks %s", locale => {
    const words = desktopMessages[locale];
    const queue = running(locale, "queue");
    const steer = running(locale, "steer");
    expect(queue).toContain(`>${words.queue}</button>`);
    expect(queue).toContain(`title="${words.steerInstead}">${words.steer.toLocaleLowerCase(locale)}</button>`);
    expect(steer).toContain(`>${words.steer}</button>`);
    expect(steer).toContain(`title="${words.queueInstead}">${words.queue.toLocaleLowerCase(locale)}</button>`);
    expect(running(locale, "queue", true)).toContain(`>${words.sending}</button>`);
    expect(words.forNewLine).toContain("{key}");
    expect(queue).not.toContain("{key}");
    expect(queue).not.toMatch(/ for a new line/);
    for (const key of queuedRow) expect(queue, key).toContain(words[key]);
  });
});
