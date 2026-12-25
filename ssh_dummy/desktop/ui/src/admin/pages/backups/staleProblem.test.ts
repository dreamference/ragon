// @vitest-environment happy-dom
// A passphrase refusal from an earlier form must not stay on the page once a later action has succeeded.
import { act, createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it } from "vitest";
import { presentedActions } from "../../production";
import { mockPrimary, previewActions, type AdminTransport, type Result, type Session } from "../../transport";
import { backupsText } from "./english";
import { BackupsPage } from "./BackupsPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };

function transport(): AdminTransport {
  const base = mockPrimary();
  const status = { ok: true, summary: "", fields: {
    destination: "this-node", fingerprint: "abcd1234abcd1234", timezone: "UTC", next: "", schedule: { every: "day", at: "02:30" },
    last: null, backups: [],
  } } as Result;
  return {
    ...base,
    catalogue: node => [...base.catalogue(node), ...presentedActions(), ...previewActions()],
    fetchPicks: () => Promise.resolve(["this-node"]),
    run: (request, token) => request.action === "backup.status" ? Promise.resolve(status)
      : request.action === "backup.now" ? Promise.resolve({ ok: true, summary: "Backup finished." } as Result)
      : base.run(request, token),
  };
}

describe("backups page messages", () => {
  it("clears an earlier form problem when a backup then succeeds", async () => {
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    const fleet = transport();
    await act(async () => { root.render(h(BackupsPage, { node: fleet.nodes[0], session, transport: fleet })); });
    const form = host.querySelector<HTMLInputElement>("input[name=first]")!.form!;
    form.querySelector<HTMLInputElement>("input[name=first]")!.value = "a-long-enough-passphrase";
    form.querySelector<HTMLInputElement>("input[name=again]")!.value = "another-long-passphrase";
    await act(async () => { form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
    expect(host.querySelector("[role=alert]")?.textContent).toBe(backupsText.mismatch);
    await act(async () => { host.querySelector<HTMLButtonElement>("[data-admin-control=backup-node]")!.click(); });
    for (const button of host.ownerDocument.querySelectorAll<HTMLButtonElement>("dialog button, [role=dialog] button")) {
      if (/confirm|back up/i.test(button.textContent ?? "")) await act(async () => { button.click(); });
    }
    expect(host.textContent).toContain("Backup finished.");
    expect([...host.querySelectorAll("[role=alert]")].map(node => node.textContent)).not.toContain(backupsText.mismatch);
    act(() => root.unmount());
    host.remove();
  });
});
