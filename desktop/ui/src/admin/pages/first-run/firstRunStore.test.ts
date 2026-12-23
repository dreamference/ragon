import { afterEach, describe, expect, it, vi } from "vitest";
import { browserStore, loadState, saveState, shouldOffer, freshState, type Store } from "./firstRun";

afterEach(() => vi.unstubAllGlobals());

const throwing: Store = {
  getItem: () => { throw new Error("locked"); },
  setItem: () => { throw new Error("full"); },
};

describe("first-run storage failures", () => {
  it("browserStore is null without localStorage", () => {
    vi.stubGlobal("localStorage", undefined);
    expect(browserStore()).toBeNull();
  });

  it("browserStore is null when reading localStorage throws", () => {
    Object.defineProperty(globalThis, "localStorage", { configurable: true, get() { throw new Error("denied"); } });
    try {
      expect(browserStore()).toBeNull();
    } finally {
      delete (globalThis as { localStorage?: unknown }).localStorage;
    }
  });

  it("browserStore returns localStorage when present", () => {
    const fake = { getItem: () => null, setItem: () => undefined };
    vi.stubGlobal("localStorage", fake);
    expect(browserStore()).toBe(fake);
  });

  it("a refusing store loses only the resume point", () => {
    expect(loadState(throwing, "p")).toBeNull();
    expect(() => saveState(throwing, "p", freshState())).not.toThrow();
    expect(shouldOffer(throwing, "p", false)).toBe(true);
  });

  it("rejects negative, fractional and missing step or marks", () => {
    const get = (value: string): Store => ({ getItem: () => value, setItem: () => undefined });
    for (const bad of [
      '{"step":-1,"marks":{},"finished":false}',
      '{"step":1.5,"marks":{},"finished":false}',
      '{"marks":{},"finished":false}',
      '{"step":1,"finished":false}',
      '{"step":1,"marks":{},"finished":false,"x":1}'.replace('"step":1', '"step":"1"'),
    ]) expect(loadState(get(bad), "p")).toBeNull();
  });

  it("drops marks that are neither done nor skipped", () => {
    const store: Store = { getItem: () => '{"step":1,"marks":{"host":"maybe","account":"skipped"},"finished":true}', setItem: () => undefined };
    expect(loadState(store, "p")).toEqual({ step: 1, marks: { account: "skipped" }, finished: true });
  });
});
