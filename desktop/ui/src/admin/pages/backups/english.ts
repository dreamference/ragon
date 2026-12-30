// English source for the Backups page; keys are ready to move into the translation table in one step.
import { localized, msg } from "../../../i18n";
export const backupsText = localized({
  scheduleHeading: "Destination and schedule",
  title: "Backups", loading: "Reading the backup state.", unreadable: "The backup state could not be read.",
  linuxRequired: "Backups from this page require a Linux node in this version.",
  unavailable: "This node offers no backups.",
  destination: "Destination", noDestination: "No destination is set yet.", choose: "Choose a destination",
  keyNote: "Every backup is encrypted with a key made from the backup passphrase. The node keeps the key, never the passphrase; restoring with the passphrase on a node with no key keeps the derived key.",
  passphrase: "Backup passphrase", again: "Backup passphrase again", mismatch: "The two passphrases differ.",
  short: "The passphrase must be at least 8 characters.",
  setDestination: "Set destination", destinationEffect: (name: string, node: string) =>
    msg("{node} will write its backups to {name}, encrypted with a key from the passphrase you typed.", { node, name }),
  fingerprint: (id: string) => msg("Key {id}", { id }), noKey: "No backup key yet.",
  schedule: "Schedule", every: { day: "Every day", week: "Every week" }, at: "At (UTC)", scheduleZone: "UTC",
  setSchedule: "Save schedule",
  next: (when: string) => msg("Next run: {when}", { when }), noNext: "No schedule is set.",
  last: "Last result", noLast: "No backup has run yet.", lastOk: "Succeeded", lastFailed: "Failed",
  backUpNow: "Back up now", backUpNode: "Back up this node", backUpAll: (count: number) => msg("Back up all {count} nodes", { count }), running: "Backing up…",
  backUpTitle: "Back up", backUpNodeNote: (node: string) => msg("Copies the accounts and settings of {node} to its destination now.", { node }),
  fleetTitle: "Whole fleet", fleetNote: (count: number) => msg("Starts a backup on each of the {count} nodes, each to its own destination. Use it only when every node should be backed up now.", { count }),
  restoreSource: "From", restoreTarget: "Into", restoreConsequence: (node: string) =>
    msg("Replaces the accounts and settings on {node} with those in the chosen backup. Changes made on {node} since that backup are lost.", { node }),
  restorePrimary: "A primary's backup makes a new machine the primary. This revokes the old primary's certificate: the nodes no longer accept the old machine.",
  restoreFiles: (count: number) => msg("Backup files ({count})", { count }),
  needsPassphrase: "needs passphrase",
  restore: "Restore", restoreChoose: "Choose a backup", restoreChooseUtc: "Choose a backup (times in UTC)", restoreNone: "There is no backup in the destination.",
  verified: "verified",
  unverified: "unverified",
  unverifiedNote: "Backups marked unverified have not been checked with this node's held key yet; their timestamp and contents are authenticated before restore applies anything.",
  restorePassphrase: "Backup passphrase (needed when this node does not hold the backup's key)",
  passphraseNeeded: "Enter the backup passphrase to restore an unverified backup whose key this node does not hold.",
  restoreButton: "Restore…", restoreEffect: (file: string, node: string) =>
    msg("{node} will replace its accounts and settings with those in {file}.", { node, file }),
  failed: "The action could not be completed.",
  jobUnread: "The progress of this job cannot be read. See Jobs for how it ended.",
});
