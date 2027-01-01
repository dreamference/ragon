// Both shipped clients render the same turn status and message boundaries.
export function completedAskAnswer(page, question) {
  return page.locator(".turn.turn-completed").filter({
    has: page.locator(".item.user").and(page.getByText(question, { exact: true })),
    hasNot: page.locator(".turn-error"),
  }).locator(".item.agent");
}
