import { askRow } from "../../ask/anchors";
import { formatEpochUtc, type AccountEntry, type RegularKeyEntry } from "./accounts";
import { accountsText as text } from "./english";
import type { LinkEntry } from "../signin/signin";

/** The Accounts detail (spec §5): sign-in methods, masked identity, last re-check, role, group, last use, lock and inventory. */
export function AccountDetail({ account, link, keys, canUnlock, busy, unlock }: {
  account: AccountEntry; link: LinkEntry | undefined; keys: readonly RegularKeyEntry[];
  canUnlock: boolean; busy: boolean; unlock(): void;
}) {
  const found = [...(account.hasPassword ? [text.methodPassword] : []), ...(link ? [text.methodCompany] : [])];
  const methods = found.length ? found.join(", ") : account.hasPassword === null ? text.lockUnknown : text.methodNone;
  const own = keys.filter(key => key.username === account.username);
  return <details>
    <summary>{text.detail(account.username)}</summary>
    <dl>
      <dt>{text.localId}</dt><dd>{account.userId ?? text.lockUnknown}</dd>
      <dt>{text.methods}</dt><dd>{methods}</dd>
      <dt>{text.externalIdentity}</dt><dd>{link ? `${link.issuer} · ${link.subject}` : text.noLink}</dd>
      <dt>{text.lastRecheck}</dt><dd>{link
        ? (link.checked ? formatEpochUtc(link.checked) : text.neverChecked) + (link.checkResult ? ` · ${link.checkResult}` : "")
          + (link.unchecked ? ` · ${text.uncheckedLink}` : "") + (link.suspended ? ` · ${text.suspendedLink}` : "")
        : text.notApplicable}</dd>
      <dt>{text.roleAndGroup}</dt><dd>{account.role} · {account.group ?? text.noGroup}</dd>
      <dt>{text.lastSignIn}</dt><dd>{formatEpochUtc(account.lastUse, text.never)}</dd>
      <dt>{text.lockState}</dt><dd>{account.lockedFor === null ? text.lockUnknown : account.lockedFor > 0 ? text.lockedFor(Math.max(1, Math.ceil(account.lockedFor / 60))) : text.notLocked}
        {canUnlock && (account.lockedFor ?? 1) > 0 && <button type="button" disabled={busy} {...askRow("accounts", "node.user.unlock", account.username)} onClick={unlock}>
          {text.unlock}</button>}</dd>
      <dt>{text.keyInventory}</dt><dd>{own.length ? own.map(key => key.name).join(", ") : text.none}</dd>
      <dt>{text.bindingInventory}</dt><dd>{account.channels.length ? account.channels.map(channel => channel.kind).join(", ") : text.none}</dd>
    </dl>
  </details>;
}
