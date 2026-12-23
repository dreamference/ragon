// The installer's one question (specs/DREAMFERENCE_FRONTDOOR.md R2), in the words every installer
// uses: contracts/install-question.json holds them, and InstallQuestionPage.test.tsx compares.
export const INSTALL_WORDS = {
  question: "Is this the first Ragon machine here?",
  first: "First machine",
  join: "Add to my cluster",
  join_note: "it works for a primary you already have",
  found: "Primaries on this network:",
  none_found: "No primary was found on this network. A first machine is listed once its first account is made.",
  alone_note: "It works alone for now: it can be added to a cluster, but it cannot have nodes yet.",
  finish: "To finish, run this on {primary}:",
} as const;
