// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { copyText } from "./clipboard";
import { LinkDialog, siteOf } from "./LinkDialog";

vi.mock("./clipboard", () => ({ copyText: vi.fn() }));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type DialogProps = Parameters<typeof LinkDialog>[0];
const SAMPLE_URL = "https://docs.example.test:8443/guide?tab=links";

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.clearAllMocks();
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function renderDialog(overrides: Partial<DialogProps> = {}): DialogProps {
  const props: DialogProps = {
    url: SAMPLE_URL,
    airgappedOn: false,
    onOpen: vi.fn(),
    onClose: vi.fn(),
    notice: vi.fn(),
    ...overrides,
  };
  act(() => root.render(<LinkDialog {...props} />));
  return props;
}

function buttonByText(label: string): HTMLButtonElement | undefined {
  return Array.from(host.querySelectorAll("button")).find((btn) => btn.textContent?.trim() === label);
}

describe("siteOf", () => {
  it("returns host with optional port and falls back to raw input when invalid", () => {
    expect(siteOf("https://docs.example.test/start")).toBe("docs.example.test");
    expect(siteOf(SAMPLE_URL)).toBe("docs.example.test:8443");
    expect(siteOf("not a valid url")).toBe("not a valid url");
  });
});

describe("LinkDialog", () => {
  it("renders normal state, focuses primary action, and fires open/cancel/backdrop callbacks", () => {
    const props = renderDialog();
    const dialog = host.querySelector('[role="dialog"][aria-label="Open a link"]');
    expect(dialog).not.toBeNull();
    expect(host.querySelector("h3")?.textContent).toBe("Open this link in your browser?");
    expect(host.querySelector(".link-site")?.textContent).toBe("docs.example.test:8443");
    expect(host.querySelector(".link-url code")?.textContent).toBe(SAMPLE_URL);
    expect(host.querySelector(".dialog-note")).toBeNull();

    const openBtn = buttonByText("Open in your browser");
    expect(document.activeElement).toBe(openBtn);

    act(() => openBtn?.click());
    expect(props.onOpen).toHaveBeenCalledTimes(1);

    act(() => { dialog?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    expect(props.onClose).not.toHaveBeenCalled();

    act(() => { host.querySelector(".dialog-backdrop")?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    expect(props.onClose).toHaveBeenCalledTimes(1);

    act(() => buttonByText("Cancel")?.click());
    expect(props.onClose).toHaveBeenCalledTimes(2);
  });

  it("renders airgapped state without open button and focuses copy button", () => {
    renderDialog({ airgappedOn: true });
    expect(host.querySelector("h3")?.textContent).toBe("Airgapped is on");
    expect(host.querySelector(".dialog-note")?.textContent).toBe(
      "With airgapped on, Ragon opens no address. You can copy it.",
    );
    expect(buttonByText("Open in your browser")).toBeUndefined();
    expect(document.activeElement).toBe(buttonByText("Copy the address"));
  });

  it("closes on Escape using latest callback without stealing focus across re-renders", () => {
    const firstClose = vi.fn();
    const nextClose = vi.fn();
    const props = renderDialog({ onClose: firstClose });
    const cancelBtn = buttonByText("Cancel");
    cancelBtn?.focus();

    act(() => root.render(<LinkDialog {...props} onClose={nextClose} />));
    expect(document.activeElement).toBe(cancelBtn);

    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", cancelable: true }));
    expect(nextClose).not.toHaveBeenCalled();

    const esc = new KeyboardEvent("keydown", { key: "Escape", cancelable: true });
    window.dispatchEvent(esc);
    expect(esc.defaultPrevented).toBe(true);
    expect(firstClose).not.toHaveBeenCalled();
    expect(nextClose).toHaveBeenCalledTimes(1);
  });

  it("handles copy success, false fallback notice, and rejection notice", async () => {
    const mockedCopy = vi.mocked(copyText);
    const props = renderDialog();
    const clickCopy = () => act(async () => { buttonByText("Copy the address")?.click(); await Promise.resolve(); });

    mockedCopy.mockResolvedValueOnce(true);
    await clickCopy();
    expect(mockedCopy).toHaveBeenCalledWith(SAMPLE_URL);
    expect(props.onClose).toHaveBeenCalledTimes(1);
    expect(props.notice).not.toHaveBeenCalled();

    mockedCopy.mockResolvedValueOnce(false);
    await clickCopy();
    expect(props.notice).toHaveBeenCalledWith("The address could not be copied: select it and copy it by hand.");

    const failure = new Error("clipboard unavailable");
    mockedCopy.mockRejectedValueOnce(failure);
    await clickCopy();
    expect(props.notice).toHaveBeenCalledWith(failure);
  });
});
