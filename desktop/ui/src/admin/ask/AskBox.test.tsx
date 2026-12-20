// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { loadAdminLocale } from "../../i18n";
import { mockPrimary, type Session } from "../transport";
import { useAskBox } from "./AskBox";
import type { AskPorts } from "./port";

const transport = mockPrimary();
const ports: AskPorts = { answer: { ask: async () => ({ kind: "answer", text: "Sample answer" }) } };
const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };

function Harness({ phone, user }: { phone: boolean; user: string }) {
  const box = useAskBox({
    ports, transport, session: { ...session, user }, area: "dashboard", node: transport.nodes[0],
    phone, locale: "fr", openArea() {}, openJob() {},
  });
  return <>{box.button}{box.panel}</>;
}

it("labels Ask as Preview on desktop and phone and shows the notice once per user", async () => {
  await loadAdminLocale("fr");
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  localStorage.clear();
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  const render = (phone: boolean, user: string) => act(() => root.render(<Harness key={user} {...{ phone, user }} />));
  const click = (id: string) => act(() => host.querySelector<HTMLButtonElement>(`[data-testid="${id}"]`)!.click());
  const notice = () => host.querySelector(".ask-preview-notice")?.textContent;
  const exactNotice = "Ask is a preview. It can be wrong. It never acts without your confirmation. Check what it proposes before you confirm.";

  try {
    render(false, "sample-account");
    expect(notice()).toBeUndefined();
    expect(host.querySelector(".ask-open .ask-preview-tag")?.textContent).toBe("Preview");
    click("ask-open");
    expect(host.querySelector(".ask-panel h2 .ask-preview-tag")?.textContent).toBe("Preview");
    expect(notice()).toBe(exactNotice);
    click("ask-close");
    click("ask-open");
    expect(notice()).toBeUndefined();

    render(true, "sample-other-account");
    click("ask-open");
    expect(host.querySelector("dialog h2 .ask-preview-tag")?.textContent).toBe("Preview");
    expect(notice()).toBe(exactNotice);

    render(true, "sample-account");
    click("ask-open");
    expect(host.querySelector("dialog h2 .ask-preview-tag")?.textContent).toBe("Preview");
    expect(notice()).toBeUndefined();
  } finally {
    act(() => root.unmount());
    host.remove();
    localStorage.clear();
    vi.unstubAllGlobals();
  }
});

it("shows the second of two changes in the same turn only once the first card has ended (row 73)", async () => {
  await loadAdminLocale("en");
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const node = transport.nodes[0].id;
  const review = (id: string) => ({ id, expiresAt: "2099-01-01T00:00:00Z" });
  const two: AskPorts = { answer: { ask: async () => ({
    kind: "proposal", text: "Two reviews.",
    proposal: { action: "forge.on", node, inputs: {}, review: review("rv-1") },
    then: { action: "forge.off", node, inputs: {}, review: review("rv-2") },
  }) } };
  function Two() {
    const box = useAskBox({ ports: two, transport, session, area: "forge", node: transport.nodes[0], phone: false, locale: "en", openArea() {}, openJob() {} });
    return <>{box.button}{box.panel}</>;
  }
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  const turn = () => host.querySelector('[data-testid="ask-turn"]')!;
  const cards = () => [...turn().querySelectorAll('[data-testid="ask-review"]')];
  try {
    await act(async () => root.render(<Two />));
    await act(async () => host.querySelector<HTMLButtonElement>('[data-testid="ask-open"]')!.click());
    const input = host.querySelector<HTMLTextAreaElement>('[data-testid="ask-input"]')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, "Turn the forge on, then off.");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => host.querySelector<HTMLButtonElement>('[data-testid="ask-send"]')!.click());
    await act(async () => { await new Promise(done => setTimeout(done, 0)); });
    expect(cards()).toHaveLength(1);
    expect(host.querySelectorAll('[data-testid="ask-review"]')).toHaveLength(1);
    await act(async () => cards()[0].querySelector<HTMLButtonElement>('[data-testid="ask-review-cancel"]')!.click());
    // The first card has ended and keeps its place; the second is the one open card, in the same turn.
    expect(turn().querySelectorAll('[data-testid="ask-review-discarded"]')).toHaveLength(1);
    expect(cards()).toHaveLength(1);
    expect(host.querySelectorAll('[data-testid="ask-review"]')).toHaveLength(1);
    await act(async () => cards()[0].querySelector<HTMLButtonElement>('[data-testid="ask-review-cancel"]')!.click());
    expect(turn().querySelectorAll('[data-testid="ask-review-discarded"]')).toHaveLength(2);
    expect(cards()).toHaveLength(0);
  } finally {
    act(() => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});
