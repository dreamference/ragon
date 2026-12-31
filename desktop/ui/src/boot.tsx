// Evaluated only after the Admin language is in (main.tsx): every text module below reads it when it is
// evaluated, and some keep what they read (module-scope labels, captured effect text).
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App } from "./App";
import { PetView } from "./PetView";
import { QuickView } from "./QuickView";
import { host } from "./bridge";
import { themeStorageKey } from "./prefs";
import { browserThemeHost, startTheme } from "./theme";
import { installTitleTips } from "./titletips";

// Styles that belong to one host (the desktop app's frameless title bar) key on this.
document.documentElement.dataset.host = host();

// The theme (theme.ts): set before the first render, then kept on the system's or the user's choice.
startTheme(browserThemeHost(host(), themeStorageKey()));

// Every title shows as the app's own tooltip (titletips.ts).
installTitleTips(document);

const root = document.getElementById("root");
const adminPreview = import.meta.env.DEV && new URLSearchParams(location.search).has("admin-preview");
if (root) {
  createRoot(root).render(
    <StrictMode>
      {location.hash === "#pet" ? <PetView /> : location.hash === "#quick" ? <QuickView /> : <App adminPreview={adminPreview} />}
    </StrictMode>,
  );
}
