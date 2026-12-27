// What the web page shows for Admin while the browser's account is refused: a way to sign in again, in the
// language chosen for Admin, and the way back to the chat.
import { RagonMark } from "./icons";
import { adminLocaleAttributes } from "./i18n";
import { desktopLabel, useDesktopLanguage } from "./i18n/desktop";

export function WebSignIn({ back }: { back(): void }) {
  const locale = useDesktopLanguage(true).locale ?? "en";
  return <main className="startup" {...adminLocaleAttributes(locale)}>
    <RagonMark size={24} />
    <h1>{desktopLabel("webSignIn", locale)}</h1>
    <a href="/signin?reauth=1">{desktopLabel("webSignInLink", locale)}</a>
    <button type="button" onClick={back}>{desktopLabel("backToChat", locale)}</button>
  </main>;
}
