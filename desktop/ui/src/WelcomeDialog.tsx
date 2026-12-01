// First run (DESKTOP_PARITY §4.5 item 29, DESKTOP_PARITY_CLAUDE §2.12, DESKTOP §16 B6; owner answer 10):
// shown once, to someone with no chats yet, as steps on a page of its own, one question each with a
// Continue button and dots for where you are: how to start (a project folder, a chat with no folder,
// another agent's setup brought over, a question in Ask), two things worth knowing, then Start. Start,
// or Not now, marks it seen (`welcomed`). After it the home screen carries a collapsible Getting
// started checklist with our own steps: find the node, pick a folder, the first task.
import { useState } from "react";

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

export type GettingStartedState = "open" | "collapsed" | "done";

export interface GettingStartedStep {
  id: "node" | "folder" | "task";
  label: string;
  detail: string;
  done: boolean;
}

/** The checklist's steps, each ticked from what the window already knows. */
export function gettingStartedSteps(input: { nodeReady: boolean; hasFolder: boolean; hasTask: boolean }): GettingStartedStep[] {
  return [
    { id: "node", label: "Find the node", detail: "The machine whose model server answers: Settings › Connections lists the nodes on this network.", done: input.nodeReady },
    { id: "folder", label: "Pick a folder", detail: "A project folder the agent works in; a chat needs none.", done: input.hasFolder },
    { id: "task", label: "Run your first task", detail: "Ask for something small, such as a summary of a file.", done: input.hasTask },
  ];
}

/** The checklist's collapsible card on the home screen; nothing once dismissed. */
export function GettingStarted(props: {
  steps: GettingStartedStep[];
  state: GettingStartedState;
  onState: (state: GettingStartedState) => void;
  onStep: (id: GettingStartedStep["id"]) => void;
}) {
  if (props.state === "done") return null;
  const left = props.steps.filter((step) => !step.done).length;
  const open = props.state === "open";
  return (
    <section className="getting-started" aria-label="Getting started">
      <header>
        <button className="getting-started-toggle" aria-expanded={open} onClick={() => props.onState(open ? "collapsed" : "open")}>
          <Icon name={open ? "chevronDown" : "chevronRight"} size={14} />
          <strong>Getting started</strong>
          <span className="getting-started-count">{left === 0 ? "all done" : `${props.steps.length - left} of ${props.steps.length}`}</span>
        </button>
        <button className="icon" aria-label="Dismiss Getting started" title="Dismiss" onClick={() => props.onState("done")}><Icon name="x" size={14} /></button>
      </header>
      {open ? (
        <ul>
          {props.steps.map((step) => (
            <li key={step.id} className={step.done ? "done" : ""}>
              <span className="getting-started-mark" aria-hidden="true">{step.done ? <Icon name="check" size={14} /> : null}</span>
              <span className="getting-started-text"><strong>{step.label}</strong><span>{step.detail}</span></span>
              {step.done ? <span className="getting-started-done">done</span> : <button className="link-button" onClick={() => props.onStep(step.id)}>{step.id === "node" ? "Open" : step.id === "folder" ? "Choose" : "Start"}</button>}
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  );
}

export function WelcomeDialog(props: { quickShortcut: string; onChoose: (choice: WelcomeChoice) => void }) {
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
            <p>Everything runs on this machine and its own model server; nothing you write leaves it unless you let the agent search the web. A quick question, then you are in.</p>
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
            <p>{chosen ? `Next: ${chosen.title.toLowerCase()}.` : "Next: start wherever you like."} A Getting started checklist waits on the home screen: find the node, pick a folder, run your first task.</p>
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
