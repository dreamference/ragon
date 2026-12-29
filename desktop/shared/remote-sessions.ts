/** This computer as a host: what the desktop asks its own app-server. */
export type RemoteHostAction =
  | { action: "status" | "enable" | "disable" | "pair" }
  | { action: "pair-status"; code: string }
  | { action: "clients"; environmentId: string; cursor: string | null }
  | { action: "revoke"; environmentId: string; clientId: string };

/** This computer as a controller of another one, through the primary. */
export type RemoteControllerAction =
  | { action: "controller-status" | "devices" | "close" }
  | { action: "claim"; code: string }
  | { action: "open"; device: string }
  | { action: "resume"; thread: string }
  | { action: "send"; thread: string; turn: string | null; text: string };

export type RemoteSessionMessage = { type: "remote-sessions" } & (RemoteHostAction | RemoteControllerAction);

export type RemoteSessionEvent = { notification: unknown } | {
  closed: true;
  /** The sign-in it was opened with was replaced: the devices have to be paired again. */
  replaced?: true;
};
