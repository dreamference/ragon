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
  const exactNotice = "Ask is a preview. Ask explains and takes you to the right page; it does not change settings itself. It can be wrong: check what it says. Ask was tested in English.";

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
