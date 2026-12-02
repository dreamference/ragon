// The task templates on the Scheduled page (owner ruling Q3, 2026-12-02): Codex's page offers six
// ready-made tasks as cards; ours are Night Shift tasks written for this app and drawn with the app's
// own line icons. A card prefills the "Schedule a task" dialog; nothing is queued until the user
// confirms there (ScheduledView.tsx).

import type { IconName } from "./icons";
import type { Cadence } from "./cadence";

export interface NightTemplate {
  id: string;
  /** An icon of the app's own set (icons.tsx). */
  icon: IconName;
  title: string;
  /** Two lines on the card. */
  description: string;
  /** The task's words the dialog starts with. */
  task: string;
  /** How often it suggests: tonight (once) or a cadence; the user can change it. */
  repeat: "once" | Cadence;
}

export const NIGHT_TEMPLATES: readonly NightTemplate[] = [
  {
    id: "fix-tests", icon: "check", title: "Fix the failing tests",
    description: "Run the test suite, find what fails and make it pass, one fix per commit.",
    task: "Run the project's test suite. For every failing test, find the cause and fix it in the code, not in the test, one commit per fix. Leave a short note on anything you could not fix.",
    repeat: "once",
  },
  {
    id: "dependencies", icon: "refresh", title: "Update dependencies",
    description: "Bring the project's packages up to date and keep what still builds and tests.",
    task: "List the dependencies that have newer releases. Update them one at a time, run the tests after each, and keep only the updates that build and pass. Note what was held back and why.",
    repeat: "weekly",
  },
  {
    id: "docs", icon: "file", title: "Write the missing docs",
    description: "Find public code with no explanation and write it, in the project's own voice.",
    task: "Find public functions, modules and commands that have no documentation. Write short, accurate docs for them in the project's existing style. Do not change behaviour.",
    repeat: "once",
  },
  {
    id: "review-week", icon: "gitPullRequest", title: "Review the week's changes",
    description: "Read what changed in the last seven days and list risks, bugs and loose ends.",
    task: "Read the commits of the last seven days. Write a review with the bugs, risky changes, missing tests and loose ends you find, each with the file and line. Do not change any code.",
    repeat: "weekly",
  },
  {
    id: "tidy", icon: "code", title: "Tidy up the code",
    description: "Remove dead code, unused imports and duplicated helpers, with the tests still green.",
    task: "Find dead code, unused imports and duplicated helpers. Remove or merge them in small commits, running the tests after each. Do not change behaviour.",
    repeat: "once",
  },
  {
    id: "security", icon: "shield", title: "Look for security problems",
    description: "Check for leaked secrets, unsafe input handling and risky commands, and report.",
    task: "Search the project for committed secrets, unsafe handling of input, shell commands built from user text and risky file permissions. Write a report with each finding, where it is and how to fix it. Do not change any code.",
    repeat: "once",
  },
];

/** A template by id, or null. */
export function templateById(id: string): NightTemplate | null {
  return NIGHT_TEMPLATES.find((entry) => entry.id === id) ?? null;
}
