export type RemoteSessionMessage =
  | { type: "remote-session/status" }
  | { type: "remote-session/host"; action: "enable" | "disable" | "code" }
  | { type: "remote-session/pair"; code: string }
  | { type: "remote-session/devices" }
  | { type: "remote-session/open"; device: string }
  | { type: "remote-session/resume"; thread: string }
  | { type: "remote-session/send"; thread: string; turn: string | null; text: string }
  | { type: "remote-session/close" };

export type RemoteSessionEvent = { notification: unknown } | { closed: true };
