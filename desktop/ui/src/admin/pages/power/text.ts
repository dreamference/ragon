import { localized, msg } from "../../../i18n";
/** Every user-facing string of the Power page (spec 7.3, RQ-30.1, RQ-30.2). English source; keys ready for the translation table. */
export const powerText = localized({
  title: "Power",
  restart: "Restart service", chooseService: "Choose a service",
  service: "Service", restartEffect: (service: string, node: string) => msg("Restart {service} on {node}.", { service, node }),
  restartDone: (service: string, node: string) => msg("Restarted {service} on {node}.", { service, node }),
  reboot: "Reboot",
  shutdown: "Shut down",
  force: "Force while a job runs",
  refused: (count: number, node: string) =>
    msg("{count, plural, one {# job is running on {node}. Wait for it, or tick \"Force while a job runs\".} other {# jobs are running on {node}. Wait for them, or tick \"Force while a job runs\".}}", { count, node }),
  helperRequired: "Power controls require a working root helper with the power verb.",
  effect: (action: string, node: string, force: boolean) => force ? msg("{action} {node}. Every session ends. Running jobs will also end.", { action, node }) : msg("{action} {node}. Every session ends.", { action, node }),
  onTheNode: (node: string) => msg("The web server cannot restart or turn off a machine. Type the command in a terminal on {node}; wait for running jobs first.", { node }),
  forceNote: "Forcing ends the running jobs with the machine.",
  done: (kind: string, node: string) => msg("{kind} sent to {node}.", { kind, node }),
  failed: "The machine did not accept the request.",
  cuts: "This ends every session on the machine.",
} as const);
