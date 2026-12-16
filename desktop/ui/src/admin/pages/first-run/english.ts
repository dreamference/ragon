// English source for the first-run setup wizard (owner answer 33, spec RQ-33.1); the keys move into
// the translation table in one step with the other Admin pages.
export const firstRunText = {
  title: "Set up this node",
  intro: (node: string) =>
    `A few steps to get ${node} ready. Every step can be skipped and done later from its area.`,
  progress: (step: number, total: number) => `Step ${step} of ${total}`,
  optional: "Optional",
  back: "Back",
  next: "Continue",
  skip: "Skip for now",
  skipSetup: "Skip setup",
  finish: "Finish setup",
  reopen: "Run first-run setup again",
  doLater: (area: string) => `Do this later in ${area}.`,
  missing: "This node does not offer this step yet.",
  done: "Done",
  skipped: "Skipped",
  open: "Not done yet",
  steps: {
    account: "Admin account",
    host: "Host safety checks",
    model: "Model download",
    role: "Primary or secondary",
    remote: "Remote access",
    bridge: "Phone bridge",
    check: "Final check",
  },
  hints: {
    account: "The first account is the admin of the node. A second sign-in step for admins is optional.",
    host: "Check that this machine can load a model without freezing, and apply the recommended settings.",
    model: "Download the model this node serves. A large model takes a while; the download continues as a job.",
    role: "A node is either the primary, which holds accounts and Admin, or a secondary that follows a primary.",
    remote: "Reach this node from outside your network over the remote access overlay with HTTPS and sign-in.",
    bridge: "Send messages to Ragon and get job-end messages on your phone.",
    check: "Read this node's summary and its host checks once more.",
  },
  accountExists: (user: string) => `The first admin account is ${user}. You are signed in with it.`,
  accountsOff: (node: string) =>
    `Accounts are off on ${node}: only someone at the node itself can use Admin. To make the first admin account, run this at the node:`,
  accountCommand: "ragon-admin node user add <name>",
  accountRefused: (node: string) =>
    `The first account of ${node} is made only at the node itself, not from the local network or over remote access.`,
  primaryChoice: "This node is the primary",
  secondaryChoice: "This node joins another primary",
  primaryNow: (node: string) => `${node} is the primary now. Add secondaries later in Nodes with Add node.`,
  secondaryHow:
    "On the primary, open Nodes and choose Add node: it shows a one-time code. Type or scan that code on this node; the primary pairs it, sets itself as its primary, syncs the model and checks it.",
  summaryTitle: "Steps",
  laterTitle: "Left for later",
  allDone: "Every step is done.",
  openArea: (area: string) => `Open ${area}`,
};
