// The types of completed_ask_turn.mjs for the desktop's end-to-end tests. Written by shape: this folder has no packages.
export function completedAskAnswer<Found>(page: { locator(selector: string): Found }, question: string): Found;
export function exactAskAnswer(
  page: { locator(selector: string): unknown; waitForTimeout(ms: number): Promise<void> },
  question: string,
  text: string,
  timeoutMs: number,
): Promise<boolean>;
