// The first-run card of browser use above Work's composer (BROWSER_USE §5.2, §9.1; row BU28): which
// browser Ragon found, the page that switches its consented remote debugging on, what the consent
// question and banner mean, that Ragon works only in its own window, and whose background traffic
// is whose. Shown once per browser and system (browserFirstRun.ts); Got it keeps it away.

import { Icon } from "./icons";
import type { BrowserFirstRun } from "./browserFirstRun";
import { useDesktopText } from "./i18n/desktop";

export function BrowserFirstRunCard({ note, onDismiss }: { note: BrowserFirstRun; onDismiss: () => void }) {
  const { text: t } = useDesktopText();
  return (
    <section className="browser-first-run" aria-label={note.title}>
      <header>
        <Icon name="globe" size={16} />
        <strong>{note.title}</strong>
        <span className="spacer" />
        <button className="primary" onClick={onDismiss}>{t("gotIt")}</button>
      </header>
      <ul>
        {note.lines.map((line) => <li key={line}>{line}</li>)}
      </ul>
    </section>
  );
}
