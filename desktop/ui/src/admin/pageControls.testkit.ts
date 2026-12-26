// What a person does on an Admin page, for the tests that drive one in a DOM.
import { act } from "react";

import { ADMIN_PASSWORD } from "./pythonAdmin.testkit";

export async function until<T>(read: () => T | undefined | null | false, what: string): Promise<T> {
  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline) {
    const found = read();
    if (found) return found;
    await act(async () => { await new Promise(done => setTimeout(done, 10)); });
  }
  throw new Error(`timed out waiting for ${what}`);
}

export function type(field: HTMLInputElement | HTMLSelectElement, value: string) {
  return act(async () => {
    const prototype = field instanceof HTMLSelectElement ? HTMLSelectElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(field, value);
    field.dispatchEvent(new Event("input", { bubbles: true }));
    field.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

export async function press(host: HTMLElement, selector: string) {
  const button = await until(() => host.querySelector<HTMLButtonElement>(`${selector}:not([disabled])`), selector);
  await act(async () => { button.click(); });
}

/** Answers the confirmation the control opened: the password, the phrase it asks for, Confirm. */
export async function confirm(host: HTMLElement) {
  const form = await until(() => host.querySelector<HTMLFormElement>("dialog form"), "the confirmation");
  const password = form.querySelector<HTMLInputElement>('input[type="password"]');
  if (password) await type(password, ADMIN_PASSWORD);
  const phrase = form.querySelector<HTMLInputElement>("input[data-phrase]");
  if (phrase) await type(phrase, phrase.getAttribute("data-phrase")!);
  await press(form, '.dialog-buttons button:not([type="button"])');
}
