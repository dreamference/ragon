import { mkdtemp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { describe, expect, it, vi } from "vitest";

const handlers = vi.hoisted(() => new Map<string, (request: Request) => Promise<Response>>());
vi.mock("electron", () => ({
  protocol: { handle: (scheme: string, handler: (request: Request) => Promise<Response>) => handlers.set(scheme, handler) },
  session: { defaultSession: { webRequest: { onBeforeRequest: () => undefined } } },
}));

import { IMAGE_STORE, SCHEME, imageFile, serve } from "./app-protocol";

describe("images in the app window", () => {
  it("come from the image search store, by the names the service writes and no other", () => {
    expect(IMAGE_STORE.endsWith(path.join(".config", "dreamference", "image-search", "data", "images"))).toBe(true);
    expect(imageFile("/store", "/images/0123456789abcdef.jpg")).toBe(path.join("/store", "0123456789abcdef.jpg"));
    for (const bad of ["/images/../secret.jpg", "/images/%2e%2e/x.jpg", "/images/0123456789ABCDEF.jpg", "/images/0123456789abcdef.png", "/images/a.jpg", "/index.html"]) {
      expect(imageFile("/store", bad)).toBeNull();
    }
  });

  it.fails("bug #6333: serves an image stored by the macOS sidecar", async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), "app-image-"));
    const home = path.join(root, "home");
    const userConfig = path.join(home, ".config", "dreamference", "image-search");
    const daemonImages = path.join(root, "images-data", "data", "images");
    const name = "0123456789abcdef.jpg";
    const jpeg = Uint8Array.of(0xff, 0xd8, 0xff, 0xd9);
    const secret = "fixture-secret";
    const homedir = vi.spyOn(os, "homedir").mockReturnValue(home);
    const platform = vi.spyOn(os, "platform").mockReturnValue("darwin");
    try {
      await mkdir(path.join(userConfig, "data", "images"), { recursive: true });
      await mkdir(daemonImages, { recursive: true });
      await writeFile(path.join(userConfig, "secret"), secret);
      await writeFile(path.join(daemonImages, name), jpeg);
      vi.stubGlobal("fetch", async (input: RequestInfo | URL, init?: RequestInit) => {
        const request = new Request(input, init);
        if (request.url !== `http://127.0.0.1:8768/images/${name}` ||
            request.headers.get("X-Ragon-Image-Secret") !== secret) {
          return new Response("not found", { status: 404 });
        }
        return new Response(new Uint8Array(await readFile(path.join(daemonImages, name))), {
          headers: { "Content-Type": "image/jpeg" },
        });
      });
      vi.resetModules();
      const { serve: serveWithFixtureHome } = await import("./app-protocol");
      serveWithFixtureHome(root);

      const response = await handlers.get(SCHEME)!(new Request(`app://-/images/${name}`));
      expect(response.status, "a sidecar image must resolve with an empty desktop store").toBe(200);
      expect(response.headers.get("content-type")).toBe("image/jpeg");
      expect(new Uint8Array(await response.arrayBuffer())).toEqual(jpeg);
    } finally {
      vi.unstubAllGlobals();
      platform.mockRestore();
      homedir.mockRestore();
      vi.resetModules();
      await rm(root, { force: true, recursive: true });
    }
  });
});

describe("the app's own files", () => {
  it("answer a malformed escape in the address with not found", async () => {
    serve(path.join(path.sep, "no-such-renderer"));
    const response = await handlers.get(SCHEME)!(new Request("app://-/%E0%A4"));
    expect(response.status).toBe(404);
  });
});
