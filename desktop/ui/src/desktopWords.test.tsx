// @vitest-environment happy-dom
// Package #4954, part by part: the progress word and the row preview (#1157), and the frame's logical
// sides for right-to-left, Quick Entry's box and Customize in the pet's card (#2202), Portuguese (#2118).
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { TurnProgress } from "./App";
import { DesktopLanguage, desktopLabel } from "./i18n/desktop";
import { loadAdminLocale } from "./i18n";
import { PetPreview } from "./PetView";
import { PREVIEW_DELAY, RowPreview } from "./SidebarParts";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
});

describe("words and layout (#1157, #2202, #2118)", () => {
  it("says Working under a running turn in the chosen language", async () => {
    await loadAdminLocale("pt");
    await act(async () => root.render(<DesktopLanguage.Provider value="pt"><TurnProgress /></DesktopLanguage.Provider>));
    expect(host.textContent).toBe("Trabalhando");
  });

  it("shows a chat's preview for keyboard focus and hides it when focus leaves the row", async () => {
    vi.useFakeTimers();
    await act(async () => root.render(
      <><div><button>Open chat</button><RowPreview title="A chat" age="2 d" when="Monday" place="project" /></div><button id="away">Away</button></>));
    const row = host.querySelector("button")!;
    await act(async () => { row.focus(); vi.advanceTimersByTime(PREVIEW_DELAY + 1); });
    expect(document.querySelector('[role="tooltip"]')?.textContent).toContain("A chat");
    await act(async () => { host.querySelector<HTMLButtonElement>("#away")!.focus(); });
    expect(document.querySelector('[role="tooltip"]')).toBeNull();
  });

  it("names the frame's sides by writing direction, so right-to-left mirrors them", () => {
    const rule = (file: string, selector: string) => {
      const css = readFileSync(resolve(__dirname, "styles", file), "utf8");
      return css.split("\n").filter((line) => line.startsWith(selector)).join("\n");
    };
    const sidebar = rule("p02-sidebar.css", ".sidebar-body");
    expect(sidebar).toContain("border-inline-end");
    expect(sidebar).not.toContain("border-right");
    const title = readFileSync(resolve(__dirname, "styles", "p03-titlebar.css"), "utf8");
    expect(title).not.toMatch(/border-radius: 10px 0 0 10px|border-radius: 0 10px 10px 0|border-left: none/);
  });

  it("draws Quick Entry's box and the Customize action beside the pet", async () => {
    const customize = vi.fn();
    await act(async () => root.render(
      <PetPreview size="medium" image={null} box="Quick Entry box" action={<button className="pet-preview-customize" onClick={customize}>Customize</button>} />));
    expect(host.querySelector('.pet-preview-box[aria-label="Quick Entry box"]')).not.toBeNull();
    await act(async () => host.querySelector<HTMLButtonElement>(".pet-preview-customize")!.click());
    expect(customize).toHaveBeenCalled();
    const css = readFileSync(resolve(__dirname, "styles", "p13-features-a.css"), "utf8");
    expect(css).toMatch(/\.pet-preview-box \{[^}]*width: 120px; height: 40px/);
  });

  it("calls files Arquivos in Portuguese", () => {
    expect(desktopLabel("filesFromAnswers", "pt")).toBe("Arquivos das respostas");
  });
});
