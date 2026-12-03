// English source for the Storage page; keys are ready to move into the translation table in one step.
export const storageText = {
  kinds: {
    models: "Models", caches: "Caches", logs: "Logs", indexes: "Indexes", sessions: "Sessions",
  },
  cleanLabels: {
    caches: "Clear caches", "rotated logs": "Clear rotated logs", "unused images": "Remove unused images",
  },
  usageTitle: "Disk use by kind",
  total: "In use", free: "Free", of: (free: string, total: string) => `${free} free of ${total}`,
  kept: "Models, indexes and sessions are never cleaned from here.",
  cleanTitle: "Safe clean-up",
  loading: "Reading disk use.", unreadable: "Disk use could not be read.",
  warnLow: (free: string, node: string) => `${node} has only ${free} free. Clean up now, before the disk fills.`,
  warnNear: (free: string, node: string) => `${node} is running low on disk: ${free} free.`,
  freed: (size: string) => `Freed ${size}.`, cleanFailed: "The clean-up could not be completed.",
  unavailable: "This node offers no clean-up.",
};
