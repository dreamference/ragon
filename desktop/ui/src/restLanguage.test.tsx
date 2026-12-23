// @vitest-environment happy-dom
// The command menu, the title row's menu names, the sidebar's foot, the refusals and the place names in the chosen language.
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { advisorLine } from "./advisor";
import { CommandMenu } from "./CommandMenu";
import { PermissionPicker } from "./ComposerView";
import { adminLocales, loadAdminLocale, type AdminLocale } from "./i18n";
import { COMMAND_TEXT, commandText, noteMessage, noteText } from "./i18n/commandText";
import { DesktopLanguage, desktopLabel, withParts } from "./i18n/desktop";
import { desktopMessages, type DesktopMessage } from "./i18n/desktopMessages";
import { KEYMAP } from "./keymap";
import { SidebarFoot } from "./SidebarParts";
import { slowerModeLabel } from "./slowerMode";
import { permissionChoices } from "./store";
import { TitleRow } from "./TitleRow";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
beforeEach(async () => {
  await loadAdminLocale("pt");
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});
const show = (locale: AdminLocale | null, element: ReactNode) => act(() => root.render(<DesktopLanguage.Provider value={locale}>{element}</DesktopLanguage.Provider>));
const pt = (key: DesktopMessage) => desktopLabel(key, "pt");

describe("the command menu", () => {
  const app = Object.values(import.meta.glob("./App.tsx", { query: "?raw", import: "default", eager: true }))[0] as string;
  /** The actions App.tsx gives the command menu a handler for. */
  const offered = KEYMAP.filter((action) => {
    const name = action.id.replace(/\d+$/, "");
    return action.id !== "commandMenu" && (new RegExp(`^    ${action.id}(: |,)`, "m").test(app) || (name !== action.id && app.includes(`threadCommands[\`${name}\${n}\`]`)));
  });

  it("has a translation for every command it lists, in every language", () => {
    expect(offered.length).toBeGreaterThan(70);
    for (const action of offered) {
      expect(COMMAND_TEXT[action.id.replace(/\d+$/, "")], action.id).toBeDefined();
      expect(commandText(action, null)).toEqual({ label: action.label, group: action.group });
      expect(commandText(action, "en").label).toBe(action.label);
      for (const locale of adminLocales) {
        const { label } = commandText(action, locale);
        expect(label, `${locale}:${action.id}`).not.toContain("{");
        const number = /\d+$/.exec(action.id)?.[0];
        if (number) expect(label, `${locale}:${action.id}`).toContain(number);
      }
    }
    expect(commandText({ id: "goToChat3", label: "Go to chat 3", group: "Chats" }, "pt")).toEqual({ label: "Ir para a conversa 3", group: "Conversas" });
  });

  it("has a name and a sentence for every key of the keymap, whose English is the keymap's own", () => {
    for (const action of KEYMAP) {
      expect(COMMAND_TEXT[action.id.replace(/\d+$/, "")], action.id).toBeDefined();
      expect(desktopMessages.en[noteMessage(action.id)], action.id).toBe(action.note);
      for (const locale of [null, "en"] as const) expect(noteText(action, locale)).toBe(action.note);
      for (const locale of adminLocales) expect(noteText(action, locale), `${locale}:${action.id}`).toBe(desktopMessages[locale][noteMessage(action.id)]);
    }
    const named = new Set(KEYMAP.map((action) => noteMessage(action.id)));
    // "notes" without an action behind them would be translated for nothing.
    expect(Object.keys(desktopMessages.en).filter((key) => /^note[A-Z]/.test(key) && !named.has(key as DesktopMessage))).toEqual([]);
  });

  it("shows its field, its kinds and an empty list in the chosen language, and in English without one", () => {
    const entries = (["command", "thread", "project", "settings"] as const).map((kind) => ({ id: kind, kind, label: `x ${kind}`, detail: "", shortcut: null }));
    const words = () => [host.querySelector('[role="dialog"]')!.getAttribute("aria-label"), host.querySelector("input")!.placeholder, ...[...host.querySelectorAll(".kind")].map((kind) => kind.textContent)];
    show(null, <CommandMenu entries={entries} onRun={vi.fn()} onClose={vi.fn()} />);
    expect(words()).toEqual(["Command menu", "Type a command, a chat or a project", "Command", "Chat", "Project", "Settings"]);
    show("pt", <CommandMenu entries={entries} onRun={vi.fn()} onClose={vi.fn()} />);
    expect(words()).toEqual(["Menu de comandos", "Digite um comando, uma conversa ou um projeto", "Comando", "Conversa", "Projeto", "Configurações"]);
    show("pt", <CommandMenu entries={[]} onRun={vi.fn()} onClose={vi.fn()} />);
    expect(host.querySelector(".empty")!.textContent).toBe("Nenhum resultado.");
  });
});

it("names the title row's menus in the chosen language and still asks for them by their own names", () => {
  const onMenu = vi.fn();
  show("pt", <TitleRow mac={false} onMenu={onMenu} onMaximize={vi.fn()}>{null}</TitleRow>);
  const names = [...host.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
  expect(names.map((name) => name.textContent)).toEqual(["Arquivo", "Editar", "Exibir", "Ajuda"]);
  act(() => names[3].click());
  expect(onMenu.mock.calls[0][0]).toBe("Help");
});

it("says the air gap and the advisor's state in the chosen language", () => {
  const foot = (locale: AdminLocale | null) => {
    const line = advisorLine({ state: "on", node: "box-b", level: "verdict" }, false, (key) => desktopLabel(key, locale));
    show(locale, <SidebarFoot node={null} airgapped={{ level: "on", source: "" }} advisor={line} />);
    return host.textContent;
  };
  expect(foot(null)).toBe("Air-gappedAdvisor: on (box-b, verdict only)");
  expect(foot("pt")).toBe("Isolado da redeConselheiro: ligado (box-b, só o veredito)");
  expect(advisorLine({ state: "on", node: "box-b", level: "auto" }, true, pt).text).toBe("à espera de box-b");
  expect(advisorLine({ state: "off", node: null, level: "auto" }, false, pt).text).toBe("desligado (nenhum nó conselheiro)");
  expect(advisorLine(null, false, pt).text).toBe("desconhecido");
});

it("labels an older Mac's node in the chosen language", () => {
  const line = "Older-Mac mode: the node's Mac is older Apple silicon, so conversations are limited to 64K tokens of context and only one conversation runs at a time.";
  expect(slowerModeLabel(line, pt)).toEqual({ text: "Modo para Macs mais antigos: contexto de 64K, uma conversa de cada vez", detail: line });
  expect(slowerModeLabel("Older-Mac mode: slower.", pt)?.text).toBe("Modo para Macs mais antigos");
});

it("gives the reason a permission is refused in the chosen language", () => {
  const reasons = (locale: AdminLocale | null) => {
    const choices = permissionChoices([{ id: ":read-only", allowed: false } as never], true);
    show(locale, <PermissionPicker key={locale} choices={choices} value=":workspace" onChange={vi.fn()} onLearn={vi.fn()} />);
    act(() => host.querySelector<HTMLButtonElement>(".permission-chip")!.click());
    return [...host.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]:disabled')].map((row) => [row.title, row.querySelector(".picker-detail")!.textContent]);
  };
  expect(reasons(null).map(([title]) => title)).toEqual([expect.stringMatching(/^airgapped is on, and Full Access/), "not allowed by this machine's requirements"]);
  const full = desktopMessages.pt.refusedAirgapped;
  expect(reasons("pt")).toEqual([[full, full], ["não permitido pelos requisitos desta máquina", "não permitido pelos requisitos desta máquina"]]);
});

it("puts elements into a sentence where the language wants them", () => {
  show("pt", <p>{withParts(desktopMessages.hi.airgappedLevel, { level: <strong>on</strong>, source: "config.toml" })}</p>);
  expect(host.querySelector("p")!.innerHTML).toBe("नेटवर्क अलगाव <strong>on</strong> है (config.toml)।");
});
