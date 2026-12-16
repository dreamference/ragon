// English source for the Settings page; keys are ready to move into the translation table in one step.
import { localized, msg } from "../../../i18n";
export const settingsEn = localized({
  title: "Settings",
  save: "Save",
  restartNeeded: "Needs a restart",
  noRestart: "Takes effect at once",
  range: (low: number, high: number) => msg("Allowed: {low} to {high}", { low, high }),
  outOfRange: "The value is outside its safe range.",
  advanced: "Advanced: the settings file (read-only)",
  restartOffer: "Restart now",
  empty: "This section has no settings yet.",
});
