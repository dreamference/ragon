// The Scheduled page's "Schedule a task" dialog for the end-to-end tests: opens it from New task when it
// is not open, with Advanced expanded, and answers its locator.

import type { Locator, Page } from "@playwright/test";

export async function taskForm(page: Page): Promise<Locator> {
  const form = page.getByRole("dialog", { name: "Schedule a task" });
  if (!(await form.isVisible())) await page.getByRole("navigation", { name: "Scheduled sidebar" }).getByRole("button", { name: "New task" }).click();
  const advanced = form.locator("details.schedule-advanced");
  if (!(await advanced.evaluate((node) => (node as HTMLDetailsElement).open))) await advanced.locator("summary").click();
  return form;
}
