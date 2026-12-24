import { localized, msg } from "../../../i18n";

/** Every user-facing string of the rollback section of the Updates page. */
export const updatesText = localized({
  heading: "Previous version",
  offer: (node: string, installed: string, previous: string) =>
    msg("{node} runs {installed}. It keeps {previous} and can go back to it.", { node, installed, previous }),
  button: "Roll back",
  effect: (node: string, installed: string, previous: string) =>
    msg("{node} goes back from {installed} to {previous}.", { node, installed, previous }),
  stops: (services: string) => msg("Stops: {services}.", { services }),
  stopsNothing: "No service stops.",
  modelLoads: "The model loads again. Until then the node gives no answers.",
  dataStays: "Your data and accounts are not rolled back.",
  command: (node: string) => msg("To go back, type this command in a terminal on {node}. It asks before it changes anything.", { node }),
  noPrevious: "This node keeps no previous version yet. The next update keeps the one it replaces.",
  unfinished: "An update or a rollback of this node is not finished.",
  unknown: "This node cannot tell which versions it keeps.",
  checkAgain: "Check again",
  stale: "The versions on this node changed. Nothing was rolled back. Check the two versions and try again.",
  disabled: "Update rollback was switched off on this node. Nothing was changed.",
  conflict: "An update or a rollback of this node is not finished. Nothing was changed.",
  failed: "The rollback did not start.",
});
