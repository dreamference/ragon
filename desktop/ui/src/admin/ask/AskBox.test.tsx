// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { loadAdminLocale } from "../../i18n";
import { mockPrimary, type Session } from "../transport";
import { useAskBox } from "./AskBox";
import type { AskPorts } from "./port";

// The acting paths stay covered: these tests run with the app's Ask action switch on (askSwitch.test.ts has it off).
vi.mock("../askSwitch", () => ({ ASK_ACTIONS_IN_APP: true, ASK_IN_APP: true }));

const transport = mockPrimary();
const ports: AskPorts = { answer: { ask: async () => ({ kind: "answer", text: "Sample answer" }) } };
const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };

function Harness({ phone, user, acting = true }: { phone: boolean; user: string; acting?: boolean }) {
  const box = useAskBox({
    acting, ports, transport, session: { ...session, user }, area: "dashboard", node: transport.nodes[0],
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
  // An acting node's notice: Ask prepares changes there, so it never promises that it does not (review ask-advisor-mode, P2).
  const exactNotice = "Ask is a preview. It can be wrong. It never acts without your confirmation. Check what it proposes before you confirm. Ask was tested in English.";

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

it("shows no Preview badge in advisor mode, the default, and still says once what Ask does", async () => {
  await loadAdminLocale("en");
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  localStorage.clear();
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  const click = (id: string) => act(() => host.querySelector<HTMLButtonElement>(`[data-testid="${id}"]`)!.click());
  const notice = () => host.querySelector(".ask-preview-notice")?.textContent;
  try {
    for (const phone of [false, true]) {
      localStorage.clear();
      act(() => root.render(<Harness key={String(phone)} phone={phone} user="advisor-account" acting={false} />));
      expect(host.querySelector(".ask-preview-tag")).toBeNull();
      expect(host.querySelector('[data-testid="ask-open"]')?.getAttribute("aria-describedby")).toBeNull();
      click("ask-open");
      expect(host.querySelector(".ask-preview-tag")).toBeNull();
      expect(notice()).toContain("tested in English");
      expect(notice()).toContain("it does not change settings itself");
      expect(notice()).not.toMatch(/preview/i);
      click("ask-close");
    }
  } finally {
    act(() => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});
