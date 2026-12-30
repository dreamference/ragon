// The row over the whole window in the desktop app (APP_UI_MATCH R15, R25): Back, Forward and the sidebar toggle,
// then the application menu's names, with the window's own controls at the right (the overlay, theme.ts). A name opens
// that menu of the application (shell.ts), so there is one list of entries and keys. A Mac has them in its own menu bar.

import type { ReactNode } from "react";

import type { AppMenuName } from "./bridge";
import { adminLocaleAttributes } from "./i18n";
import { useDesktopText } from "./i18n/desktop";
import type { DesktopMessage } from "./i18n/desktopMessages";

export const APP_MENUS: readonly AppMenuName[] = ["File", "Edit", "View", "Help"];
const MENU_TEXT: Record<AppMenuName, DesktopMessage> = { File: "menuFile", Edit: "menuEdit", View: "menuView", Help: "menuHelp" };

export function TitleRow(props: { mac: boolean; onMenu: (name: AppMenuName, x: number, y: number) => void; onMaximize: () => void; children: ReactNode }) {
  const { locale, text } = useDesktopText();
  return (
    <div {...(locale ? adminLocaleAttributes(locale) : {})} className="title-row" onDoubleClick={(event) => { if (event.target === event.currentTarget) props.onMaximize(); }}>
      {props.children}
      {props.mac ? null : (
        <div className="title-menus" role="menubar" aria-label={text("applicationMenu")}>
          {APP_MENUS.map((name) => (
            <button key={name} role="menuitem" aria-haspopup="menu" onClick={(event) => {
              const box = event.currentTarget.getBoundingClientRect();
              props.onMenu(name, Math.round(box.left), Math.round(box.bottom));
            }}>{text(MENU_TEXT[name])}</button>
          ))}
        </div>
      )}
    </div>
  );
}
