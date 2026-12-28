// @vitest-environment happy-dom
import { readFileSync } from "node:fs";
import path from "node:path";
import { act, createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { connectAdmin, webAuthority } from "../../../production";
import { AuthorityCard } from "./AuthorityCard";
import { certificateOnly, fingerprint, trustLines, type Authority } from "./authority";
import { authorityText as text } from "./text";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// Any bytes do: the fingerprint is over what the PEM holds.
const pem = "-----BEGIN CERTIFICATE-----\nYWJj\n-----END CERTIFICATE-----\n";
const print = "BA:78:16:BF:8F:01:CF:EA:41:41:40:DE:5D:AE:22:23:B0:03:61:A3:96:17:7A:9C:B4:10:FF:61:F2:00:15:AD";
const web = "https://primary.local:8443";
const own = { pem, web };

const roots: (() => void)[] = [];
afterEach(() => { roots.splice(0).forEach(done => done()); vi.unstubAllGlobals(); });

async function mount(load: () => Promise<Authority>) {
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  const save = vi.fn();
  await act(async () => { root.render(h(AuthorityCard, { load, save })); });
  await act(async () => { await new Promise(done => setTimeout(done, 20)); });
  roots.push(() => { act(() => root.unmount()); host.remove(); });
  return { host, save };
}
const button = (host: HTMLElement, name: string) =>
  [...host.querySelectorAll("button")].find(item => (item.getAttribute("aria-label") ?? item.textContent) === name);

it("downloads the certificate and shows its fingerprint and one line per tool", async () => {
  const copy = vi.fn(async () => {});
  vi.stubGlobal("navigator", { clipboard: { writeText: copy } });
  const { host, save } = await mount(async () => own);
  expect(await fingerprint(pem)).toBe(print);
  expect(host.textContent).toContain(print);
  expect(host.textContent).not.toContain(":8000");
  act(() => { button(host, text.download)!.click(); });
  expect(save).toHaveBeenCalledWith("ragon-ca.pem", pem);
  const lines = trustLines(own);
  expect(lines.map(item => item.id)).toEqual(["curl", "requests", "openai", "node", "git", "linux", "macos", "windows"]);
  for (const { line } of lines) expect(host.textContent).toContain(line);
  await act(async () => { button(host, text.copyLine("git"))!.click(); });
  expect(copy).toHaveBeenCalledWith('git config --global http.https://primary.local:8443/.sslCAInfo "$PWD/ragon-ca.pem"');
  expect(host.textContent).toContain(text.copied("git"));
});

it("says there is no certificate yet, with no button", async () => {
  const { host } = await mount(async () => ({ pem: null, web }));
  expect(host.textContent).toContain(text.none);
  expect(host.querySelector("button")).toBeNull();
});

it("says when the certificate cannot be read and reads it again on request", async () => {
  const load = vi.fn<() => Promise<Authority>>().mockRejectedValueOnce(new Error("away")).mockResolvedValue(own);
  const { host } = await mount(load);
  expect(host.textContent).toContain(text.failed);
  expect(button(host, text.download)).toBeUndefined();
  await act(async () => { button(host, text.retry)!.click(); await new Promise(done => setTimeout(done, 20)); });
  expect(button(host, text.download)).toBeDefined();
});

it("offers one certificate and never a key or a page", () => {
  expect(certificateOnly(pem)).toBe(pem);
  for (const bad of ["<!doctype html>", `${pem}-----BEGIN PRIVATE KEY-----\nYWJj\n-----END PRIVATE KEY-----\n`, pem + pem]) {
    expect(() => certificateOnly(bad)).toThrow();
  }
});

// Whatever Admin was opened with, the server answers with its own names.
it.each([
  ["on the LAN", "https://primary.local:8443"],
  ["through the public relay", "https://box.example.com"],
  ["through a pinned forward", "https://127.0.0.1:50123"],
])("builds the lines from the primary's own name when opened %s", async (_, opened) => {
  vi.stubGlobal("location", { origin: opened, hostname: new URL(opened).hostname });
  const fetched = vi.fn(async (_url: string) => new Response(pem, { headers: { "x-ragon-lan-web": web } }));
  vi.stubGlobal("fetch", fetched);
  const read = await webAuthority();
  expect(read).toEqual(own);
  expect(fetched.mock.calls[0]![0]).toBe("/ragon/v1/ca.pem");
  const shown = trustLines(read).map(item => item.line).join("\n");
  expect(shown).toContain(`${web}/ragon/v1/ca.pem`);
  expect(shown).toContain(`http.${web}/.sslCAInfo`);
  if (opened !== web) expect(shown).not.toContain(new URL(opened).hostname);
});

it("shows a plain placeholder, never the page's address, when the name is not known", async () => {
  vi.stubGlobal("location", { origin: "https://box.example.com" });
  vi.stubGlobal("fetch", vi.fn(async () => new Response(pem, { headers: { "x-ragon-lan-web": "https://x.local; rm -rf ~" } })));
  const read = await webAuthority();
  expect(read).toEqual({ pem, web: null });
  const { host } = await mount(async () => read);
  expect(host.textContent).toContain("curl --cacert ragon-ca.pem https://PRIMARY-NAME.local:8443/ragon/v1/ca.pem");
  expect(host.textContent).toContain(text.replace("PRIMARY-NAME"));
  expect(host.textContent).not.toContain("box.example.com");
});

it("says there is none when the server holds none, and fails on another answer", async () => {
  const fetched = vi.fn<(url: string) => Promise<Response>>()
    .mockResolvedValueOnce(new Response("This server has no node certificate.\n", { status: 404 }))
    .mockResolvedValueOnce(new Response("", { status: 500 }));
  vi.stubGlobal("fetch", fetched);
  expect(await webAuthority()).toEqual({ pem: null, web: null });
  await expect(webAuthority()).rejects.toThrow();
});

it("asks for it through the app's bridge, the cluster's identity included", async () => {
  const authority = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
  const transport = await connectAdmin(async message => {
    switch (message.type) {
      case "admin/nodes": return { status: 200, body: { primary: "n1", nodes: [{ id: "n1", name: "one" }] } };
      case "admin/catalogue": return { status: 200, body: { actions: {} } };
      case "admin/public/authority": return { status: 200, body: { ok: true, ...own, authority } };
      default: throw new Error("Unexpected request");
    }
  }, true);
  expect(await transport.authority!()).toEqual({ ...own, authority });
});

it("says in the account documentation exactly what the page says", () => {
  const doc = readFileSync(path.resolve(__dirname, "../../../../../../../docs/nodes/accounts.md"), "utf8");
  for (const { line } of trustLines({ web: "https://node.local:8443" })) expect(doc).toContain(line.replace(/node\.local/g, "<node>.local"));
});

it("shows the cluster's identity first, as a computer that signs in shows it, and none that was not named", async () => {
  const authority = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
  vi.stubGlobal("fetch", vi.fn(async () => new Response(pem, { headers: { "x-ragon-lan-web": web, "x-ragon-authority": authority } })));
  const read = await webAuthority();
  expect(read).toEqual({ ...own, authority });
  const { host } = await mount(async () => read);
  expect(host.querySelector("code")!.textContent).toBe("BA78-16BF-8F01-CFEA-4141");
  expect(host.textContent).toContain(text.identity);
  const without = await mount(async () => own);
  expect(without.host.textContent).not.toContain(text.identity);
  expect(without.host.textContent).toContain(print);
  // Anything else than a SHA-256 is no identity.
  vi.stubGlobal("fetch", vi.fn(async () => new Response(pem, { headers: { "x-ragon-lan-web": web, "x-ragon-authority": "abc" } })));
  expect(await webAuthority()).toEqual(own);
});
