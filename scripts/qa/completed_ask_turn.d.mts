// The types of completed_ask_turn.mjs for the desktop's end-to-end tests. They name what the functions call on
// Playwright's Page and Locator, by shape: this folder has no packages to take the types from.
interface AskLocator<Found> {
  filter(options: { has?: Found; hasNot?: Found }): Found;
  and(other: Found): Found;
  locator(selector: string): Found;
  allInnerTexts(): Promise<string[]>;
}
interface AskPage<Found> {
  locator(selector: string): Found;
  getByText(text: string, options: { exact: boolean }): Found;
}
export function completedAskAnswer<Found extends AskLocator<Found>>(page: AskPage<Found>, question: string): Found;
export function exactAskAnswer<Found extends AskLocator<Found>>(
  page: AskPage<Found> & { waitForTimeout(timeoutMs: number): Promise<void> },
  question: string,
  text: string,
  timeoutMs: number,
): Promise<boolean>;
