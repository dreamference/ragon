// Night Shift's timer chip at the top of Scheduled (DESKTOP §16 B5): its class and words, pure.

export interface NightTimerStatus {
  timer: "on" | "off" | "unsupported";
  window: string | null;
}

/** Whether Night Shift runs by itself, in words, for the top of Scheduled. */
export function timerWords(status: NightTimerStatus): string {
  if (status.timer === "on") return status.window ? `Night Shift is on: it works through the queue every night, ${status.window}.` : "Night Shift is on: it works through the queue every night.";
  if (status.timer === "off") return "Night Shift is off: queued tasks wait until Run now, or until it is turned on with ragon-admin night enable.";
  return "Night Shift has no timer on this computer: queued tasks run on Run now, or on the node that takes them.";
}

/** The status chip's CSS class and words for a resolved Night Shift timer status. */
export function nightTimerChip(status: NightTimerStatus): { className: string; text: string } {
  return { className: `night-timer ${status.timer}`, text: timerWords(status) };
}
