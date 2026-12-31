// After Electron is ready: one instance, the scheme handler, the session rules, the deep-link
// handler, then `main` with what the command line asked for.

import { app } from "electron";

import appConfig from "../app.json";
import { claimAppIdentity, ownsProtocol } from "./app-identity";
import { auditSeconds, workTarget } from "./args";
import { applySessionRules } from "./egress";
import { main } from "./main";

export async function bootstrap(): Promise<void> {
  const audit = auditSeconds();
  // A second `ragon-app` hands its arguments to the running one, which shows the window asked for.
  if (!app.requestSingleInstanceLock({ argv: process.argv.slice(1) })) {
    if (audit !== null) {
      console.error("ragon-app: audit: could not claim the single-instance lock");
      app.exit(1);
    } else {
      app.quit();
    }
    return;
  }
  if (ownsProtocol()) app.setAsDefaultProtocolClient(appConfig.scheme);
  // Windows: the app's ID, before any notification or window (app-identity.ts).
  claimAppIdentity();
  applySessionRules();

  await main({ work: workTarget(process.argv.slice(1)), audit });
}
