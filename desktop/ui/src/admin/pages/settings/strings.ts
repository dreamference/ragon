// English source for the Settings page; keys are ready to move into the translation table in one step.
import { localized, msg } from "../../../i18n";
export const settingsEn = localized({
  title: "Settings",
  search: "Search settings", group: "Settings group", cancel: "Cancel", loading: "Reading settings…",
  savedRefreshFailed: "Settings saved. The displayed configuration could not be refreshed.",
  reload: "Reload settings",
  failed: "The settings could not be loaded or saved.", none: "No settings match your search.",
  groups: { server: "Server", web: "Web", nightShift: "Night Shift", indexes: "Indexes", sidecars: "Sidecars" },
  save: "Save",
  restartNeeded: "Needs a restart",
  noRestart: "Takes effect at once",
  range: (low: number, high: number) => msg("Allowed: {low} to {high}", { low, high }),
  outOfRange: "The value is outside its safe range.",
  advanced: "Advanced: the settings file (read-only)",
  restartOffer: "Restart now",
  empty: "This section has no settings yet.",
});
