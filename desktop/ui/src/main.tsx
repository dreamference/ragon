// The Admin language first: text modules read it when they are evaluated and rendered.
import "./i18n/start";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import "../../../ragon-rs/web/static/design.css";
import "./fonts.css";
import "./styles.css";

import { App } from "./App";
import { PetView } from "./PetView";
import { QuickView } from "./QuickView";
import { host } from "./bridge";
import { STORAGE_KEY } from "./prefs";
import { browserThemeHost, startTheme } from "./theme";

// Styles that belong to one host (the desktop app's frameless title bar) key on this.
document.documentElement.dataset.host = host();

// The theme (theme.ts): set before the first render, then kept on the system's or the user's choice.
startTheme(browserThemeHost(host() === "electron" ? "electron" : "web", STORAGE_KEY));

const root = document.getElementById("root");
const adminPreview = import.meta.env.DEV && new URLSearchParams(location.search).has("admin-preview");
if (root) {
  createRoot(root).render(
    <StrictMode>
      {location.hash === "#pet" ? <PetView /> : location.hash === "#quick" ? <QuickView /> : <App adminPreview={adminPreview} />}
    </StrictMode>,
  );
}
