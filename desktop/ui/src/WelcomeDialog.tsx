// First run (DESKTOP_PARITY §4.5 item 29, DESKTOP_PARITY_CLAUDE §2.12, DESKTOP §16 B6; owner answer 10):
// shown once, to someone with no chats yet, as steps on a page of its own, one question each with a
// Continue button and dots for where you are: how to start (a project folder, a chat with no folder,
// another agent's setup brought over, a question in Ask), two things worth knowing, then Start. Start,
// or Not now, marks it seen (`welcomed`).
import { useEffect, useRef, useState, type KeyboardEvent } from "react";

import { wrapFocus } from "./AccountGate";

import { useDesktopText, withParts } from "./i18n/desktop";
import type { DesktopMessage } from "./i18n/desktopMessages";
import { Icon, RagonMark, type IconName } from "./icons";

export type WelcomeChoice = "folder" | "chat" | "import" | "ask" | "later";

/** Whether the first-run page shows: never seen, in a full window, and nothing to come back to yet. */
export function showsWelcome(welcomed: boolean, threads: number, fullWindow: boolean): boolean {
  return !welcomed && threads === 0 && fullWindow;
}

const CHOICES: { id: Exclude<WelcomeChoice, "later">; icon: IconName; title: DesktopMessage; body: DesktopMessage }[] = [
  { id: "folder", icon: "folder", title: "welcomeFolder", body: "welcomeFolderBody" },
  { id: "chat", icon: "squarePen", title: "welcomeChat", body: "welcomeChatBody" },
  { id: "import", icon: "arrowDown", title: "welcomeImport", body: "welcomeImportBody" },
  { id: "ask", icon: "messageSquare", title: "welcomeAsk", body: "welcomeAskBody" },
];

/** The pages of the first run, in order; the dots show where you are. */
export const WELCOME_STEPS = ["start", "know", "ready"] as const;

type Model = { node: string | null; here: boolean };

/** Where what you write goes: this machine, the named node, or a node whose name is not known yet. */
function Where({ model }: { model?: Model }) {
  const { text, line } = useDesktopText();
  return <p>{model?.here ? text("welcomeHere") : model?.node ? line("welcomeThere", { node: model.node }) : text("welcomeNode")}</p>;
}

/** `model`: the machine the model runs on as the account's status names it, and whether that is known to be this one. */
export function WelcomeDialog(props: { quickShortcut: string; model?: Model; onChoose: (choice: WelcomeChoice) => void }) {
  const { locale, text, line, shared } = useDesktopText();
  const [step, setStep] = useState(0);
  const [picked, setPicked] = useState<Exclude<WelcomeChoice, "later"> | null>(null);
  const chosen = CHOICES.find((choice) => choice.id === picked) ?? null;
  const nextChoice = chosen ? text(chosen.title) : null;
  const dialog = useRef<HTMLDialogElement>(null);
  const skip = useRef<HTMLButtonElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(() => {
    const page = dialog.current;
    page?.showModal();
    return () => page?.close();
  }, []);
  useEffect(() => { (step === 0 ? skip.current : heading.current)?.focus(); }, [step]);

  function keys(event: KeyboardEvent<HTMLDialogElement>) {
    if (event.key !== "Tab") return;
    const items = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")];
    const next = wrapFocus(items, document.activeElement, event.shiftKey);
    if (!next) return;
    event.preventDefault();
    next.focus();
  }

  return (
    <dialog ref={dialog} className="welcome-page" role="dialog" aria-label={text("welcomeTitle")} aria-modal="true"
      onCancel={(event) => event.preventDefault()} onKeyDown={keys}>
      <section className="welcome">
        <header className="welcome-head">
          <RagonMark size={44} />
          <button ref={skip} className="link-button welcome-skip" onClick={() => props.onChoose("later")}>{shared("admin.first-run.firstRunText.later")}</button>
        </header>
        {step === 0 ? (
          <>
            <h2>{text("welcomeTitle")}</h2>
            <Where model={props.model} />
            <p className="welcome-question" id="welcome-question">{text("welcomeQuestion")}</p>
            <div className="welcome-choices" role="radiogroup" aria-labelledby="welcome-question">
              {CHOICES.map((choice) => (
                <button key={choice.id} role="radio" aria-checked={picked === choice.id} className={`welcome-choice${picked === choice.id ? " selected" : ""}`} onClick={() => setPicked(choice.id)}>
                  <Icon name={choice.icon} size={18} />
                  <span><strong>{text(choice.title)}</strong><span className="welcome-body">{text(choice.body)}</span></span>
                </button>
              ))}
            </div>
          </>
        ) : null}
        {step === 1 ? (
          <>
            <h2 ref={heading} tabIndex={-1}>{text("welcomeKnow")}</h2>
            <p>{withParts(text("welcomeAirgap"), { command: <code>/airgapped on</code> })}</p>
            <p>{line("welcomeQuick", { shortcut: props.quickShortcut })}</p>
          </>
        ) : null}
        {step === 2 ? (
          <>
            <h2 ref={heading} tabIndex={-1}>{text("welcomeReady")}</h2>
            <p>{nextChoice ? line("welcomeNext", { choice: !locale || locale === "en" ? nextChoice.toLowerCase() : nextChoice }) : text("welcomeAnywhere")}</p>
          </>
        ) : null}
        <div className="buttons welcome-buttons">
          {step > 0 ? <button onClick={() => setStep(step - 1)}>{text("back")}</button> : null}
          {step < WELCOME_STEPS.length - 1
            ? <button className="primary" disabled={step === 0 && !picked} onClick={() => setStep(step + 1)}>{shared("admin.first-run.firstRunText.next")}</button>
            : <button className="primary" onClick={() => props.onChoose(picked ?? "chat")}>{shared("admin.sidecars.sidecarsText.start")}</button>}
        </div>
        <div className="welcome-dots" role="img" aria-label={line("welcomeStep", { step: step + 1, total: WELCOME_STEPS.length })}>
          {WELCOME_STEPS.map((name, index) => <span key={name} className={index === step ? "on" : ""} />)}
        </div>
      </section>
    </dialog>
  );
}
