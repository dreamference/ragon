// English source for the Backups page; keys are ready to move into the translation table in one step.
import { localized, msg } from "../../../i18n";
export const backupsText = localized({
  scheduleHeading: "Destination and schedule",
  title: "Backups", loading: "Reading the backup state.", unreadable: "The backup state could not be read.",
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
  backUpNow: "Back up now", backUpAll: "Back up every node", running: "Backing up…",
  restore: "Restore", restoreChoose: "Choose a backup", restoreNone: "There is no backup in the destination.",
  verified: "verified",
  unverified: "unverified",
  passphraseRequired: "passphrase required",
  unverifiedNote: "Backups marked unverified have not been checked with this node's held key yet; their timestamp and contents are authenticated before restore applies anything.",
  restorePassphrase: "Backup passphrase (needed when this node does not hold the backup's key)",
  passphraseNeeded: "Enter the backup passphrase to restore an unverified backup whose key this node does not hold.",
  restoreButton: "Restore…", restoreEffect: (file: string, node: string) =>
    msg("{node} will replace its accounts and settings with those in {file}.", { node, file }),
  failed: "The action could not be completed.",
});
