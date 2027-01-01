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

  it("another window, which counts its own tenures, has the same account's, and nobody else's (#6311)", () => {
    const one = new Keeping();
    const before = one.accountOf(one.now);
    for (const key of [BOB, ANN]) one.read(key);
    const sent = one.accountOf(one.now);
    const two = known();
    expect(two.tenureOf(sent)).not.toBe(one.now);
    expect([sent, before].map((account) => two.whose(two.tenureOf(account)))).toEqual(["here", "here"]);
    expect([BOB, ""].map((account) => two.whose(two.tenureOf(account)))).toEqual(["gone", "gone"]);
    two.read("");
    expect(two.whose(two.tenureOf(sent))).toBe("away");
    one.read("");
    expect(two.whose(two.tenureOf(one.accountOf(one.now)))).toBe("here");
  });

  it("the first account has what was written before it was read, also after a sign-in", () => {
    const keeping = new Keeping();
    const before = keeping.now;
    keeping.read("");
    keeping.changing();
    keeping.read(ANN);
    expect(keeping.whose(before)).toBe("here");
  });

  // This expected "here" once: that no account was ever read does not say that nobody else is there by now.
  it("what was written before any account was read is put away while none can be, and there again with the first one", () => {
    const keeping = new Keeping();
    const before = keeping.now;
    keeping.read(null);
    expect([keeping.sure, keeping.whose(before)]).toEqual([false, "away"]);
    keeping.read(ANN);
    expect([keeping.sure, keeping.whose(before)]).toEqual([true, "here"]);
  });

  it("what was written while the account could not be read is nobody's after a change", () => {
    const keeping = new Keeping();
    const before = keeping.now;
    keeping.read(null);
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

  // This expected "here" once: a reading that fails does not say that the account is still there, so nothing of it is shown or sent.
  it("an account that cannot be read has its words neither here nor gone, whether or not somebody signed in or out", () => {
    const keeping = known();
    const ann = keeping.now;
    keeping.read(null);
    expect([keeping.sure, keeping.whose(ann), keeping.whoseKey(draftKeyOf("work", "one", ann))]).toEqual([false, "away", "away"]);
    // The time is the account's still: what holds its words does not start anew.
    expect(keeping.now).toBe(ann);
    keeping.read(ANN);
    expect([keeping.sure, keeping.whose(ann)]).toEqual([true, "here"]);
    keeping.changing();
    keeping.read(null);
    expect([keeping.sure, keeping.whose(ann)]).toEqual([false, "away"]);
    keeping.read(ANN);
    expect([keeping.sure, keeping.whose(ann)]).toEqual([true, "here"]);
  });

  it("nothing is here while it is not known who is, and another account found then has none of it", () => {
    const keeping = known();
    const ann = keeping.now;
    keeping.read("");
    const nobody = keeping.now;
    keeping.read(null);
    expect([keeping.whose(ann), keeping.whose(nobody)]).toEqual(["away", "away"]);
    keeping.read("");
    expect([keeping.whose(ann), keeping.whose(nobody)]).toEqual(["away", "here"]);
    keeping.read(ANN);
    keeping.changing();
    expect(keeping.whose(ann)).toBe("away");
    keeping.read(null);
    keeping.read(BOB);
    expect([keeping.whose(ann), keeping.whose(nobody), keeping.whose(keeping.now)]).toEqual(["gone", "gone", "here"]);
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
