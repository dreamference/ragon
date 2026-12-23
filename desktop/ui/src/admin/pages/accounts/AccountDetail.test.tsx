import { Children, isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import type { LinkEntry } from "../signin/signin";
import { AccountDetail } from "./AccountDetail";
import { formatEpochUtc, type AccountEntry, type RegularKeyEntry } from "./accounts";
import { accountsText as text } from "./english";

interface UnlockButtonProps {
  type?: string; disabled?: boolean; onClick?: () => void; children?: ReactNode;
  "data-ask-page"?: string; "data-ask-id"?: string; "data-ask-row"?: string;
}

const makeAccount = (overrides: Partial<AccountEntry> = {}): AccountEntry => ({
  username: "acct-alpha", role: "user", created: 1_700_000_000, lastUse: null, group: null,
  limits: { sessions: null, tokensPerDay: null }, effectiveLimits: { sessions: null, tokensPerDay: null },
  devices: [], sessions: [], channels: [], lockedFor: 0, userId: null, hasPassword: false, ...overrides,
});

const makeLink = (overrides: Partial<LinkEntry> = {}): LinkEntry => ({
  username: "acct-alpha", role: "user", issuer: "idp-primary", subject: "sub-001",
  checked: null, checkResult: null, review: false, suspended: false, unchecked: false, ...overrides,
});

function buildProps(overrides: Partial<Parameters<typeof AccountDetail>[0]> = {}): Parameters<typeof AccountDetail>[0] {
  return {
    account: overrides.account ?? makeAccount(), link: overrides.link, keys: overrides.keys ?? [],
    canUnlock: overrides.canUnlock ?? false, busy: overrides.busy ?? false, unlock: overrides.unlock ?? (() => undefined),
  };
}

function readFields(html: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const match of html.matchAll(/<dt>([^<]*)<\/dt><dd>([\s\S]*?)<\/dd>/g)) {
    out[match[1]] = match[2].replace(/<button[\s\S]*?<\/button>/g, "");
  }
  return out;
}

function findButton(node: ReactNode): ReactElement<UnlockButtonProps> | undefined {
  for (const child of Children.toArray(node)) {
    if (!isValidElement<{ children?: ReactNode }>(child)) continue;
    if (child.type === "button") return child as ReactElement<UnlockButtonProps>;
    const nested = findButton(child.props.children);
    if (nested) return nested;
  }
  return undefined;
}

describe("AccountDetail", () => {
  it("renders unlinked fallback values, unknown states, and unlocked state", () => {
    const html = renderToStaticMarkup(<AccountDetail {...buildProps({ account: makeAccount({ hasPassword: null, lockedFor: null }) })} />);
    expect(html).toContain(`<summary>${text.detail("acct-alpha")}</summary>`);
    expect(readFields(html)).toEqual({
      [text.localId]: text.lockUnknown,
      [text.methods]: text.lockUnknown,
      [text.externalIdentity]: text.noLink,
      [text.lastRecheck]: text.notApplicable,
      [text.roleAndGroup]: `user · ${text.noGroup}`,
      [text.lastSignIn]: text.never,
      [text.lockState]: text.lockUnknown,
      [text.keyInventory]: text.none,
      [text.bindingInventory]: text.none,
    });

    const unlocked = renderToStaticMarkup(<AccountDetail {...buildProps({ account: makeAccount({ hasPassword: false, lockedFor: 0 }), canUnlock: true })} />);
    expect(readFields(unlocked)[text.methods]).toBe(text.methodNone);
    expect(readFields(unlocked)[text.lockState]).toBe(text.notLocked);
    expect(unlocked).not.toContain("<button");
  });

  it("renders combined methods, external link flags, rounded lock duration, and own keys", () => {
    const keys: readonly RegularKeyEntry[] = [
      { selector: "sel-1", username: "acct-alpha", name: "cli-key", lastUse: null },
      { selector: "sel-2", username: "acct-other", name: "other-key", lastUse: null },
      { selector: "sel-3", username: "acct-alpha", name: "ci-key", lastUse: 1_700_000_100 },
    ];
    const html = renderToStaticMarkup(<AccountDetail {...buildProps({
      account: makeAccount({
        role: "admin", group: "team-ops", userId: "uid-42", hasPassword: true,
        lastUse: 1_700_086_400, lockedFor: 125, channels: [{ id: "c1", kind: "signal" }, { id: "c2", kind: "chat" }],
      }),
      link: makeLink({ checked: 1_700_000_000, checkResult: "verified", unchecked: true, suspended: true }),
      keys,
    })} />);
    expect(readFields(html)).toEqual({
      [text.localId]: "uid-42",
      [text.methods]: `${text.methodPassword}, ${text.methodCompany}`,
      [text.externalIdentity]: "idp-primary · sub-001",
      [text.lastRecheck]: `${formatEpochUtc(1_700_000_000)} · verified · ${text.uncheckedLink} · ${text.suspendedLink}`,
      [text.roleAndGroup]: "admin · team-ops",
      [text.lastSignIn]: formatEpochUtc(1_700_086_400),
      [text.lockState]: text.lockedFor(3),
      [text.keyInventory]: "cli-key, ci-key",
      [text.bindingInventory]: "signal, chat",
    });

    const companyOnly = renderToStaticMarkup(<AccountDetail {...buildProps({ account: makeAccount({ hasPassword: false, lockedFor: 10 }), link: makeLink() })} />);
    expect(readFields(companyOnly)[text.methods]).toBe(text.methodCompany);
    expect(readFields(companyOnly)[text.lastRecheck]).toBe(text.neverChecked);
    expect(readFields(companyOnly)[text.lockState]).toBe(text.lockedFor(1));
  });

  it("renders unlock Ask row button when permitted, invokes unlock callback, and honours busy", () => {
    const unlock = vi.fn<() => void>();
    const tree = AccountDetail(buildProps({ account: makeAccount({ lockedFor: 90 }), canUnlock: true, unlock }));
    const btn = findButton(tree);
    expect(btn?.props.type).toBe("button");
    expect(btn?.props.disabled).toBe(false);
    expect(btn?.props["data-ask-page"]).toBe("accounts");
    expect(btn?.props["data-ask-id"]).toBe("node.user.unlock");
    expect(btn?.props["data-ask-row"]).toBe("acct-alpha");
    expect(btn?.props.children).toBe(text.unlock);
    btn?.props.onClick?.();
    expect(unlock).toHaveBeenCalledTimes(1);

    expect(findButton(AccountDetail(buildProps({ account: makeAccount({ lockedFor: 90 }), canUnlock: false })))).toBeUndefined();
    expect(findButton(AccountDetail(buildProps({ account: makeAccount({ lockedFor: null }), canUnlock: true, busy: true })))?.props.disabled).toBe(true);
  });
});
