import { helpEn, actionHelp, fieldHelp, docsLink, askPrompt, type AskContext } from "./helpText";
import type { Action } from "../transport";

/** One short explanation with a docs link; `field` picks a field's text, else the action's. */
export function Help({ action, field }: { action: Pick<Action, "id" | "area">; field?: string }) {
  const text = field ? fieldHelp(action.id, field) : actionHelp(action);
  if (!text) return null;
  return <p className="admin-help">{text} <a href={docsLink(action.area, action.id)}>{helpEn.docs}</a></p>;
}

/** Opens Ask with the page's context through the host's `open` callback; the callback gets text only. */
export function AskRagon({ context, open }: { context: AskContext; open(prompt: string): void }) {
  return <button type="button" className="admin-ask-ragon" title={helpEn.askHint} onClick={() => open(askPrompt(context))}>{helpEn.ask}</button>;
}
