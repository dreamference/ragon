// `[features] remote_sessions` for what is already open. New actions read the switch themselves; this
// ends what an earlier "on" started: the idle blocker, this app's connections to other computers, its
// SSH projects, and other computers' access to this one. A file that cannot be read counts as off.

import type { RemoteAwake } from "./remote-awake";
import type { RemoteSessions } from "./remote-sessions";
import type { AppServer } from "./server";
import type { SshProject } from "./ssh-project";

/** The longest an open subscription outlives the switch, besides the time its connection takes to close. */
export const SWITCH_INTERVAL = 2000;

export interface RemoteParts {
  enabled: () => boolean;
  awake: Pick<RemoteAwake, "followSwitch">;
  sessions: Pick<RemoteSessions, "switchedOff">;
  sshProjects: ReadonlyMap<number, Pick<SshProject, "end">>;
  closeSshProject: (window: number) => void;
  server: Pick<AppServer, "followRemoteSwitch">;
}

export function applyRemoteSwitch({ enabled, awake, sessions, sshProjects, closeSshProject, server }: RemoteParts): void {
  awake.followSwitch();
  if (!enabled()) {
    sessions.switchedOff();
    for (const [window, project] of [...sshProjects]) {
      project.end("Remote sessions are switched off.");
      closeSshProject(window);
    }
  }
  // A request that failed is made again the next time: the server is asked for its state each time.
  server.followRemoteSwitch().catch(() => {});
}

/** Follows the switch until the returned function is called. */
export function followRemoteSwitch(parts: RemoteParts, interval = SWITCH_INTERVAL): () => void {
  const timer = setInterval(() => applyRemoteSwitch(parts), interval);
  timer.unref();
  return () => clearInterval(timer);
}
