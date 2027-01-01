// Both shipped clients render the same turn status and message boundaries.
export function completedAskAnswer(page, question) {
  return page.locator(".turn.turn-completed").filter({
    has: page.locator(".item.user").and(page.getByText(question, { exact: true })),
    hasNot: page.locator(".turn-error"),
  }).locator(".item.agent");
}

// True once the question's own completed turn holds exactly `text`; false when `timeoutMs` passes first.
export async function exactAskAnswer(page, question, text, timeoutMs) {
  const answer = completedAskAnswer(page, question);
  const until = Date.now() + timeoutMs;
  while (Date.now() < until) {
    const texts = await answer.allInnerTexts();
    if (texts.length === 1 && texts[0].trim() === text) return true;
    await page.waitForTimeout(250);
  }
  return false;
}
