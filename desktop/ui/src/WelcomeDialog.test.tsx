// @vitest-environment happy-dom
// First-run page: visibility rule, steps, rendered states, callbacks.
import { act } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

import { loadAdminLocale } from "./i18n";
import { DesktopLanguage } from "./i18n/desktop";
import { WELCOME_STEPS, WelcomeDialog, showsWelcome } from "./WelcomeDialog";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

async function inWelcome(check: (host: HTMLElement) => Promise<void>, locale: "ja" | null = null, onChoose = vi.fn()) {
  if (locale) await loadAdminLocale(locale);
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  try {
    await act(async () => root.render(<DesktopLanguage.Provider value={locale}>
      <WelcomeDialog quickShortcut="Ctrl+Space" onChoose={onChoose} />
    </DesktopLanguage.Provider>));
    await check(host);
  } finally {
    await act(async () => root.unmount());
    host.remove();
  }
}

describe("showsWelcome", () => {
  it("shows only when unseen, empty and in a full window", () => {
    expect(showsWelcome(false, 0, true)).toBe(true);
    expect(showsWelcome(true, 0, true)).toBe(false);
    expect(showsWelcome(false, 2, true)).toBe(false);
    expect(showsWelcome(false, 0, false)).toBe(false);
  });
});

describe("WELCOME_STEPS", () => {
  it("has three steps for the dots", () => {
    expect(WELCOME_STEPS).toHaveLength(3);
  });
});

describe("WelcomeDialog", () => {
  it("renders the first step with four choices and a disabled Continue", () => {
    const html = renderToStaticMarkup(<WelcomeDialog quickShortcut="Ctrl+Space" onChoose={vi.fn()} />);
    expect(html).toContain("Welcome to Ragon");
    expect(html).toContain("How do you want to start?");
    expect(html.match(/role="radio"/g)).toHaveLength(4);
    expect(html).toContain("Step 1 of 3");
    expect(html).toMatch(/<button class="primary" disabled="">Continue<\/button>/);
    expect(html).not.toContain("Back");
  });

  it("says that all runs on this machine only where that is known (#1691)", () => {
    const html = (model?: { node: string | null; here: boolean }) => renderToStaticMarkup(<WelcomeDialog quickShortcut="Ctrl+Space" model={model} onChoose={vi.fn()} />);
    const here = "Everything runs on this machine";
    expect(html({ node: "spark-1", here: true })).toContain(here);
    expect(html({ node: "spark-1", here: false })).toContain("The model runs on spark-1");
    for (const unsure of [undefined, { node: null, here: false }, { node: "spark-1", here: false }]) {
      expect(html(unsure)).not.toContain(here);
    }
    expect(html()).toContain("The model runs on your node");
  });

  it("calls onChoose with later from Not now", async () => {
    const onChoose = vi.fn();
    await inWelcome(async (host) => {
      await act(async () => host.querySelector<HTMLButtonElement>(".welcome-skip")!.click());
      expect(onChoose).toHaveBeenCalledWith("later");
    }, null, onChoose);
  });

  it.fails("welcome controls follow DesktopLanguage (bug #5876)", async () => {
    await inWelcome(async (host) => {
      const firstChoice = host.querySelector<HTMLButtonElement>('[role="radio"]')!;
      await act(async () => firstChoice.click());
      const primary = host.querySelector<HTMLButtonElement>(".welcome-buttons .primary")!;
      const firstPage = [host.querySelector("h2")?.textContent, firstChoice.querySelector("strong")?.textContent, primary.textContent];
      await act(async () => primary.click());
      const back = host.querySelector<HTMLButtonElement>(".welcome-buttons button:not(.primary)")!;
      const backText = back.textContent;
      await act(async () => back.click());
      expect(host.querySelector('[aria-checked="true"]')).not.toBeNull();
      expect(firstPage).toEqual(["Ragon へようこそ", "プロジェクトフォルダーを開く", "続行"]);
      expect(backText).toBe("戻る");
    }, "ja");
  });
});
