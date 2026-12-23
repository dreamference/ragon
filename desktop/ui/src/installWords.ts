// The installer's one question (specs/DREAMFERENCE_FRONTDOOR.md R2), in the words every installer
// uses: contracts/install-question.json holds them, and installWords.test.ts compares.
export const INSTALL_WORDS = {
  question: "Is this your first Ragon machine, or do you want to add it to your cluster?",
  first: "First machine",
  first_note: "It works on its own.",
  join: "Add to my cluster",
  join_note: "It helps the machine that already runs Ragon on your network.",
  none_found: "No cluster was found on this network.",
  found: "Clusters on this network:",
  choose: "Choose one",
  alone_note: "A Mac or Windows machine works on its own or joins a cluster. It cannot have machines of its own yet.",
  finish: "To finish, run this on {primary}:",
} as const;
