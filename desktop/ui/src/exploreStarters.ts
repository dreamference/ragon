// The starter tasks of the Explore page (ExploreView.tsx): bundled with the app and written for it, so the page has
// something to offer with no network and nothing installed. "Start chat" puts the words in the composer; the user sends them.

import type { IconName } from "./icons";

export interface Starter {
  id: string;
  /** An icon of the app's own set (icons.tsx). */
  icon: IconName;
  /** The side of the app the chat starts on. */
  where: "ask" | "work";
  title: string;
  description: string;
  /** The words the composer starts with. */
  prompt: string;
  /** What the task needs before it is sent. */
  needs: string;
}

export const STARTERS: readonly Starter[] = [
  {
    id: "explain", icon: "messageSquare", where: "ask", title: "Explain a topic",
    description: "A short answer first, then the detail and an example.",
    prompt: "Explain this topic to me. Start with the answer in two sentences, then the detail, then one worked example. The topic: ",
    needs: "A topic, written at the end of the question.",
  },
  {
    id: "compare", icon: "check", where: "ask", title: "Compare two options",
    description: "A table of what differs, and which one fits you.",
    prompt: "Compare these two options for me. List what matters for the choice, show both side by side in a table, and say which one you would take and what would change your mind. The options: ",
    needs: "The two options, written at the end of the question.",
  },
  {
    id: "summarise", icon: "file", where: "ask", title: "Summarise a document",
    description: "The main points, the decisions and what is still open.",
    prompt: "Summarise the attached document: its main points, what it decides, and what it leaves open. Quote the line behind each decision.",
    needs: "A document, attached to the question.",
  },
  {
    id: "tour", icon: "folder", where: "work", title: "Get to know this project",
    description: "What it does, how it is laid out and how to run it.",
    prompt: "Give me a tour of this project: what it does, how its folders are laid out, where it starts, and how to build, run and test it. Change nothing.",
    needs: "A project folder.",
  },
  {
    id: "fix-test", icon: "terminal", where: "work", title: "Fix a failing test",
    description: "Find the cause and repair the code, not the test.",
    prompt: "Run this project's tests. Take the first one that fails, find out why, and fix the cause in the code with the smallest change. Then run the tests again and tell me what you changed.",
    needs: "A project folder with tests that run here.",
  },
  {
    id: "write-tests", icon: "code", where: "work", title: "Write missing tests",
    description: "Cover the code that has none, in the project's style.",
    prompt: "Find the most important code in this project that no test covers. Write tests for it in the style of the tests that are here, and run them. Do not change how the code behaves.",
    needs: "A project folder.",
  },
  {
    id: "review", icon: "gitFork", where: "work", title: "Review my changes",
    description: "Read what is not committed yet and name the risks.",
    prompt: "Review the changes in this project that are not committed yet. List the faults you find, the worst first, each with its file and line and how to fix it. Change nothing.",
    needs: "A project folder under Git, with changes in it.",
  },
];
