/** Every user-facing string of the Power page (spec 7.3, RQ-30.1, RQ-30.2). English source; keys ready for the translation table. */
export const powerText = {
  title: "Power",
  restart: "Restart service", chooseService: "Choose a service",
  service: "Service", restartEffect: (service: string, node: string) => `Restart ${service} on ${node}.`,
  restartDone: (service: string, node: string) => `Restarted ${service} on ${node}.`,
  reboot: "Reboot",
  shutdown: "Shut down",
  force: "Force while a job runs",
  refused: (count: number, node: string) =>
    `${count} job${count === 1 ? " is" : "s are"} running on ${node}. Wait for ${count === 1 ? "it" : "them"}, or tick "Force while a job runs".`,
  helperRequired: "Power controls require a working root helper with the power verb.",
  effect: (action: string, node: string, force: boolean) => `${action} ${node}. Every session ends.${force ? " Running jobs will also end." : ""}`,
  forceNote: "Forcing ends the running jobs with the machine.",
  done: (kind: string, node: string) => `${kind} sent to ${node}.`,
  failed: "The machine did not accept the request.",
  cuts: "This ends every session on the machine.",
} as const;
