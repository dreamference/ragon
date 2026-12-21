// Settings › Profile and Personalization (DESKTOP_PARITY §2.15): statistics read from scratch session
// files, never the real ones, and the personal AGENTS.md.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { insights, lastTotal, readPersonal, startedAt, streaks, writePersonal } from "./insights";

const token = (total: number) => JSON.stringify({ type: "event_msg", payload: { type: "token_count", info: { total_token_usage: { input_tokens: total, total_tokens: total } } } });

function session(home: string, day: string, time: string, totals: number[], minutes: number): void {
  const [y, m, d] = day.split("-");
  const dir = path.join(home, "sessions", y, m, d);
  fs.mkdirSync(dir, { recursive: true });
  const file = path.join(dir, `rollout-${day}T${time}-0199aaaa-bbbb.jsonl`);
  fs.writeFileSync(file, totals.map(token).join("\n") + "\n");
  const start = startedAt(path.basename(file)) as number;
  fs.utimesSync(file, new Date(start + minutes * 60_000), new Date(start + minutes * 60_000));
}

describe("the profile's statistics", () => {
  it("count sessions, tokens, the peak day, streaks and the longest session from the files' ends", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-insights-"));
    session(home, "2015-10-14", "09-00-00", [100, 1500], 30);
    session(home, "2015-10-15", "10-00-00", [4000], 95);
    session(home, "2015-10-16", "11-00-00", [200], 5);
    session(home, "2015-10-16", "15-00-00", [300], 10);
    session(home, "2015-10-01", "08-00-00", [50], 1);
    const result = insights(home, Date.parse("2015-10-16T18:00:00"));
    expect(result).toMatchObject({ sessions: 5, days: 4, lifetimeTokens: 6050, peakDay: { day: "2015-10-15", tokens: 4000 }, currentStreak: 3, longestStreak: 3 });
    expect(result.longestSession?.minutes).toBe(95);
    expect(lastTotal(`${token(7)}\n${token(9)}\n`)).toBe(9);
    expect(streaks(["2015-10-10", "2015-10-11"], "2015-10-12")).toEqual({ current: 2, longest: 2 });
    expect(streaks(["2015-10-10"], "2015-10-12")).toEqual({ current: 0, longest: 1 });
    expect(insights(path.join(home, "none")).sessions).toBe(0);
  });

  it("read and write the personal AGENTS.md", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-personal-"));
    expect(readPersonal(home)).toBe("");
    writePersonal(home, "Answer in British English.\n");
    expect(readPersonal(home)).toBe("Answer in British English.\n");
    expect(() => writePersonal(home, 42)).toThrow("at most 256 KB");
  });
});

// Row 111 of the fake-tests audit: the token count read from what `ragon` really writes. The fixture
// is two `token_count` lines of a real rollout file, as Codex wrote them (nothing of a conversation
// in them): the first and the last of a 12-minute run. The parser must read the real shape, not a
// shape this file made up, and must not depend on the usage object having no nested object in it.
describe("the profile's token count against a real rollout", () => {
  const real = fs.readFileSync(path.join(__dirname, "fixtures", "rollout-token-count.jsonl"), "utf8");

  it("reads the last total of the real lines, also from a tail that starts inside a line", () => {
    expect(lastTotal(real)).toBe(644847);
    const [first] = real.split("\n");
    expect(lastTotal(first + "\n")).toBe(30358);
    expect(lastTotal(first.slice(40) + "\n" + real.split("\n")[1] + "\n")).toBe(644847);
    expect(lastTotal("")).toBe(0);
  });

  it("is not thrown by a nested object inside the usage (a breakdown a later Codex adds)", () => {
    const event = JSON.parse(real.split("\n")[1]);
    event.payload.info.total_token_usage = { breakdown: { cached: 0 }, input_tokens: 5, total_tokens: 1234 };
    expect(lastTotal(JSON.stringify(event) + "\n")).toBe(1234);
  });

  it("counts a real session file in the profile's totals", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-insights-real-"));
    const dir = path.join(home, "sessions", "2026", "12", "02");
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, "rollout-2026-12-02T17-35-07-01a237d3-0957-7e12-8096-f91af2f75a28.jsonl"), real);
    expect(insights(home, Date.parse("2026-12-02T20:00:00")).lifetimeTokens).toBe(644847);
  });
});
