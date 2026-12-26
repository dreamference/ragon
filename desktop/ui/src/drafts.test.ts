import { describe, expect, it } from "vitest";

import { Keeping, draftKeyOf, unsentKeyOf, withDraft } from "./drafts";

describe("composer drafts", () => {
  it("are kept per thread, a new thread's apart, and sending clears only the one it came from", () => {
    const greet = draftKeyOf("work", "t-greet");
    const other = draftKeyOf("work", "t-other");
    const fresh = draftKeyOf("work", null);
    expect(new Set([greet, other, fresh, draftKeyOf("ask", null), unsentKeyOf(1), unsentKeyOf(2)]).size).toBe(6);
    let all = withDraft({}, greet, "Hello");
    all = withDraft(all, other, (text) => `${text}Other`);
    expect([all[greet], all[other], all[fresh]]).toEqual(["Hello", "Other", undefined]);
    // A new thread's first message: typed under the new key, cleared there when it is sent, even
    // though the thread it started is what the window shows by then.
    all = withDraft(all, fresh, "Greet with Hi");
    all = withDraft(all, fresh, "");
    expect(all[fresh]).toBeUndefined();
    expect(all[greet]).toBe("Hello");
    expect(withDraft(all, greet, "Hello")).toBe(all);
  });
});

describe("whose the kept messages are (#3795)", () => {
  const ANN = "ann", BOB = "bob";
  const known = () => { const keeping = new Keeping(); keeping.read(ANN); return keeping; };

  it("the first account has what was written before it was read, also after a sign-in", () => {
    const keeping = new Keeping();
    const before = keeping.now;
    keeping.read("");
    keeping.changing();
    keeping.read(ANN);
    expect(keeping.whose(before)).toBe("here");
  });

  it("what was written while the account could not be read is nobody's after a change", () => {
    const keeping = new Keeping();
    const before = keeping.now;
    keeping.read(null);
    expect([keeping.sure, keeping.whose(before)]).toEqual([true, "here"]);
    keeping.changing();
    keeping.read(BOB);
    expect(keeping.whose(before)).toBe("gone");
  });

  it("a signed-out account's waits for it, and is gone with the next one", () => {
    const keeping = known();
    const ann = keeping.now;
    keeping.read("");
    const nobody = keeping.now;
    expect([keeping.whose(ann), keeping.whose(nobody)]).toEqual(["away", "here"]);
    keeping.read(ANN);
    expect([keeping.whose(ann), keeping.whose(nobody)]).toEqual(["here", "gone"]);
    keeping.read(BOB);
    keeping.read(ANN);
    expect([keeping.whose(ann), keeping.whose(nobody)]).toEqual(["gone", "gone"]);
  });

  it("an account that cannot be read keeps the window, unless somebody signed in or out", () => {
    const keeping = known();
    const ann = keeping.now;
    keeping.read(null);
    expect([keeping.sure, keeping.whose(ann)]).toEqual([false, "here"]);
    keeping.changing();
    keeping.read(null);
    expect([keeping.sure, keeping.whose(ann)]).toEqual([false, "away"]);
    keeping.read(ANN);
    expect([keeping.sure, keeping.whose(ann)]).toEqual([true, "here"]);
  });

  it("what is on its way waits until the account is read", async () => {
    const keeping = known();
    const ann = keeping.now;
    keeping.changing();
    const answer = keeping.settled().then(() => keeping.whose(ann));
    keeping.read(BOB);
    expect(await answer).toBe("gone");
  });

  it("an incognito question that was left takes its draft along, and no other", () => {
    const keeping = known();
    keeping.leave("one");
    expect([draftKeyOf("ask", "one", keeping.now), draftKeyOf("ask", "two", keeping.now), draftKeyOf("ask", null, keeping.now)].map((key) => keeping.whoseKey(key)))
      .toEqual(["gone", "here", "here"]);
  });
});
