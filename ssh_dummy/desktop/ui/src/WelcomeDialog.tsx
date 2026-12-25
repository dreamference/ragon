// First run (DESKTOP_PARITY §4.5 item 29, DESKTOP_PARITY_CLAUDE §2.12, DESKTOP §16 B6; owner answer 10):
// shown once, to someone with no chats yet, as steps on a page of its own, one question each with a
// Continue button and dots for where you are: how to start (a project folder, a chat with no folder,
// another agent's setup brought over, a question in Ask), two things worth knowing, then Start. Start,
// or Not now, marks it seen (`welcomed`).
import { useState } from "react";

import { useDesktopText } from "./i18n/desktop";
import { Icon, RagonMark, type IconName } from "./icons";

export type WelcomeChoice = "folder" | "chat" | "import" | "ask" | "later";

/** Whether the first-run page shows: never seen, in a full window, and nothing to come back to yet. */
export function showsWelcome(welcomed: boolean, threads: number, fullWindow: boolean): boolean {
  return !welcomed && threads === 0 && fullWindow;
}

const CHOICES: { id: Exclude<WelcomeChoice, "later">; icon: IconName; title: string; body: string }[] = [
  { id: "folder", icon: "folder", title: "Open a project folder", body: "Work on code: the agent reads, edits and runs it in that folder, asking before anything you have not allowed." },
  { id: "chat", icon: "squarePen", title: "Start a chat with no folder", body: "Think something through with the agent before there is a project." },
  { id: "import", icon: "arrowDown", title: "Bring over another agent's setup", body: "Instructions, skills, MCP servers and earlier sessions from an agent you used before, chosen one by one." },
  { id: "ask", icon: "messageSquare", title: "Ask a question", body: "A question with no project: answered in a folder of its own, with web search unless airgapped is on." },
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
  const [step, setStep] = useState(0);
  const [picked, setPicked] = useState<Exclude<WelcomeChoice, "later"> | null>(null);
  const chosen = CHOICES.find((choice) => choice.id === picked) ?? null;
  return (
    <div className="welcome-page">
      <section className="welcome" role="dialog" aria-label="Welcome to Ragon">
        <header className="welcome-head">
          <RagonMark size={44} />
          <button className="link-button welcome-skip" onClick={() => props.onChoose("later")}>Not now</button>
        </header>
        {step === 0 ? (
          <>
            <h2>Welcome to Ragon</h2>
            <Where model={props.model} />
            <p className="welcome-question" id="welcome-question">How do you want to start?</p>
            <div className="welcome-choices" role="radiogroup" aria-labelledby="welcome-question">
              {CHOICES.map((choice) => (
                <button key={choice.id} role="radio" aria-checked={picked === choice.id} className={`welcome-choice${picked === choice.id ? " selected" : ""}`} onClick={() => setPicked(choice.id)}>
                  <Icon name={choice.icon} size={18} />
                  <span><strong>{choice.title}</strong><span className="welcome-body">{choice.body}</span></span>
                </button>
              ))}
            </div>
          </>
        ) : null}
        {step === 1 ? (
          <>
            <h2>Two things worth knowing</h2>
            <p><code>/airgapped on</code> in a chat closes the network to everything the agent runs.</p>
            <p>Settings › General turns on Quick Entry, a question from any app with {props.quickShortcut}.</p>
          </>
        ) : null}
        {step === 2 ? (
          <>
            <h2>You are set</h2>
            <p>{chosen ? `Next: ${chosen.title.toLowerCase()}.` : "Next: start wherever you like."}</p>
          </>
        ) : null}
        <div className="buttons welcome-buttons">
          {step > 0 ? <button onClick={() => setStep(step - 1)}>Back</button> : null}
          {step < WELCOME_STEPS.length - 1
            ? <button className="primary" disabled={step === 0 && !picked} onClick={() => setStep(step + 1)}>Continue</button>
            : <button className="primary" onClick={() => props.onChoose(picked ?? "chat")}>Start</button>}
        </div>
        <div className="welcome-dots" role="img" aria-label={`Step ${step + 1} of ${WELCOME_STEPS.length}`}>
          {WELCOME_STEPS.map((name, index) => <span key={name} className={index === step ? "on" : ""} />)}
        </div>
      </section>
    </div>
  );
}
