// What a window keeps for one account is out of sight while it is not known who is signed in (drafts.ts `Keeping`, #3795). It is
// put out of sight where it is, not taken out of the page: the words in a field are the field's own, and go on when the account
// is confirmed. For another account the caller's `key` throws it away.

import { createContext, useContext, type ReactNode } from "react";

export const ACCOUNT_HIDDEN = "It is not known right now which account is signed in. What was being written is kept, and shown again when it is.";

/** Whether it is known who is signed in (App.tsx `known`). */
export const AccountKnown = createContext(true);

/** For one element: not displayed and not to be reached. As a style of its own: `hidden` loses against a stylesheet's `display`. */
export const outOfSight = { inert: true, style: { display: "none" } } as const;

/** The same as the context says, for an element that must stay a direct child of its parent. */
export const useOutOfSight = () => (useContext(AccountKnown) ? {} : outOfSight);

/**
 * For what the stylesheets never name as a child of its parent (`.work >`, `.thread-pane >`): such an element takes `useOutOfSight`.
 * `note` says why, where the line in the composer's place is not in sight.
 */
export function Kept({ note = false, children }: { note?: boolean; children: ReactNode }) {
  const known = useContext(AccountKnown);
  return (
    <>
      <div {...(known ? { style: { display: "contents" } } : outOfSight)}>{children}</div>
      {note && !known ? <p className="empty small" role="status">{ACCOUNT_HIDDEN}</p> : null}
    </>
  );
}
