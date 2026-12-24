// Node-backed cloud execution environments and tasks (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md
// §7.5; tracker #896), shared between Electron main (`desktop/electron/src/cloud-tasks.ts`) and the
// Work UI (`desktop/ui/src/bridge.ts`, `CloudTaskView.tsx`).

export interface CloudEnvironment {
  id: string;
  label: string;
  isPinned: boolean;
  taskCount: number;
}

export interface CloudEnvironmentsAnswer {
  enabled: boolean;
  environments: CloudEnvironment[];
  error: string | null;
}

export type CloudTaskStatus = "pending" | "in_progress" | "completed" | "failed";

/** One of the user's earlier cloud tasks, as the primary's list names it (no branch, no answer yet). */
export interface CloudTaskRow {
  id: string;
  title: string;
  environmentLabel: string;
  status: CloudTaskStatus;
}

export interface CloudTasksAnswer {
  enabled: boolean;
  tasks: CloudTaskRow[];
  /** Where the primary's next page of older tasks starts; null when there are none. */
  cursor: string | null;
  error: string | null;
}

export interface CloudCreateInput {
  environmentId: string;
  environmentLabel: string;
  branch: string;
  prompt: string;
}

export interface CloudTaskRef {
  id: string;
  environmentId: string;
  environmentLabel: string;
  /** Empty when it is not known: a task opened from the primary's list. */
  branch: string;
  prompt: string;
}

export interface CloudTaskSnapshot extends CloudTaskRef {
  title: string;
  status: CloudTaskStatus;
  assistantMessages: string[];
  diff: string;
  error: string | null;
}
