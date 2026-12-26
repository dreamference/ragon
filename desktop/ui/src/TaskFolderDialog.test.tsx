// @vitest-environment happy-dom
// "New task in a folder…" (specs/DREAMFERENCE_RAGON_DESK_WORK.md §6.1, Q9): the dialog's two ways to a folder, the
// app's own folder picker and the default folder below the user's home, made the first time it is asked for.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import * as bridge from "./bridge";
import { TaskFolderDialog } from "./DeskView";
import type { Claim } from "./destination";
import { ScriptedServer } from "./scripted-server";

vi.mock("./bridge", () => ({
  homeFolder: vi.fn(),
  chooseFolder: vi.fn(),
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type DialogProps = Parameters<typeof TaskFolderDialog>[0];

const HOME = "/home/u";
const DEFAULT_FOLDER = `${HOME}/Documents/Ragon`;
const CHOOSE = "Choose folder…";
const USE_DEFAULT = "Use ~/Documents/Ragon/";

let host: HTMLDivElement;
let root: Root;
let server: ScriptedServer;
/** What the app answers the first press with; the folder comes back with it. */
const claim: Claim = { resolve: () => true, fail: () => true };

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(bridge.homeFolder).mockResolvedValue(HOME);
  vi.mocked(bridge.chooseFolder).mockResolvedValue(null);
  server = new ScriptedServer({});
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

async function renderDialog(): Promise<DialogProps> {
  const props: DialogProps = { client: server.client, onAsk: vi.fn(() => claim), onPick: vi.fn(), onClose: vi.fn(), notice: vi.fn() };
  await act(async () => root.render(<TaskFolderDialog {...props} />));
  return props;
}

const buttonByText = (label: string) => Array.from(host.querySelectorAll("button")).find((button) => button.textContent?.trim() === label);
/** Close, "Choose folder…" and "Use ~/Documents/Ragon/", in the dialog's order: whether each waits for the dialog's work. */
const waiting = () => Array.from(host.querySelectorAll<HTMLButtonElement>("button"), (button) => button.disabled);

describe("TaskFolderDialog", () => {
  it("asks the app's folder picker for 'Choose folder…' and hands the chosen folder to the new task", async () => {
    vi.mocked(bridge.chooseFolder).mockResolvedValue(`${HOME}/Documents/Invoices`);
    const props = await renderDialog();
    expect(waiting()).toEqual([false, false, false]);
    await act(async () => buttonByText(CHOOSE)!.click());
    expect(bridge.chooseFolder).toHaveBeenCalledTimes(1);
    expect(props.onPick).toHaveBeenCalledWith(`${HOME}/Documents/Invoices`, claim);
    expect(props.onAsk).toHaveBeenCalledExactlyOnceWith(false);
    // The folder the user chose is used as it is: the default folder is neither looked for nor made.
    expect(bridge.homeFolder).not.toHaveBeenCalled();
    expect(server.methods()).toEqual([]);
    expect(props.onClose).not.toHaveBeenCalled();
    expect(props.notice).not.toHaveBeenCalled();
    expect(waiting()).toEqual([false, false, false]);
  });

  it("lets nothing else be pressed while the picker is open, and picks nothing when it is dismissed", async () => {
    let answer: (folder: string | null) => void = () => {};
    vi.mocked(bridge.chooseFolder).mockImplementation(() => new Promise<string | null>((resolve) => { answer = resolve; }));
    const props = await renderDialog();
    await act(async () => buttonByText(CHOOSE)!.click());
    expect(bridge.chooseFolder).toHaveBeenCalledTimes(1);
    expect(waiting()).toEqual([true, true, true]);
    // The place is asked for in the moment of the press, not when the picker answers (#3874).
    expect(props.onAsk).toHaveBeenCalledExactlyOnceWith(false);
    // A second picker, the default folder and Close all wait for the one that is open.
    await act(async () => {
      buttonByText(CHOOSE)!.click();
      buttonByText(USE_DEFAULT)!.click();
      host.querySelector<HTMLButtonElement>("button[aria-label='Close']")!.click();
    });
    expect(bridge.chooseFolder).toHaveBeenCalledTimes(1);
    expect(bridge.homeFolder).not.toHaveBeenCalled();
    expect(props.onPick).not.toHaveBeenCalled();
    expect(props.onClose).not.toHaveBeenCalled();
    // Dismissed: nothing is picked and nothing is reported, and the dialog is as it started.
    await act(async () => answer(null));
    expect(props.onPick).not.toHaveBeenCalled();
    expect(props.notice).not.toHaveBeenCalled();
    expect(host.querySelector('[role="dialog"][aria-label="New task in a folder"]')).not.toBeNull();
    expect(waiting()).toEqual([false, false, false]);
    // So the user can choose again.
    vi.mocked(bridge.chooseFolder).mockResolvedValueOnce(`${HOME}/Desktop/Letters`);
    await act(async () => buttonByText(CHOOSE)!.click());
    expect(bridge.chooseFolder).toHaveBeenCalledTimes(2);
    expect(props.onPick).toHaveBeenCalledWith(`${HOME}/Desktop/Letters`, claim);
  });

  it("makes the default folder below the home folder for 'Use ~/Documents/Ragon/' when it is missing, and hands it to the new task", async () => {
    let exists = false;
    server = new ScriptedServer({
      "fs/readDirectory": () => {
        if (!exists) throw new Error("Missing");
        return { entries: [] };
      },
      "command/exec": () => {
        exists = true;
        return { exitCode: 0, stdout: "", stderr: "" };
      },
    });
    const props = await renderDialog();
    await act(async () => buttonByText(USE_DEFAULT)!.click());
    expect(props.onAsk).toHaveBeenCalledExactlyOnceWith(true);
    expect(bridge.homeFolder).toHaveBeenCalledTimes(1);
    expect(bridge.chooseFolder).not.toHaveBeenCalled();
    // Looked for first, made with one fixed command run in the home folder, then looked for again.
    expect(server.methods()).toEqual(["fs/readDirectory", "command/exec", "fs/readDirectory"]);
    expect(server.sent.map((sent) => sent.params?.path ?? sent.params?.cwd)).toEqual([DEFAULT_FOLDER, HOME, DEFAULT_FOLDER]);
    expect(server.sent[1].params).toMatchObject({ command: ["mkdir", "-p", "Documents/Ragon"] });
    expect(props.onPick).toHaveBeenCalledWith(DEFAULT_FOLDER, claim);
    expect(props.notice).not.toHaveBeenCalled();
    expect(props.onClose).not.toHaveBeenCalled();
    expect(waiting()).toEqual([false, false, false]);
  });

  it("says why when the default folder cannot be made, picks nothing, and stays open for the other way", async () => {
    server = new ScriptedServer({
      "fs/readDirectory": () => {
        throw new Error("Missing");
      },
      "command/exec": () => ({ exitCode: 1, stdout: "", stderr: "mkdir: permission denied" }),
    });
    const props = await renderDialog();
    await act(async () => buttonByText(USE_DEFAULT)!.click());
    expect(props.onPick).not.toHaveBeenCalled();
    expect(props.notice).toHaveBeenCalledTimes(1);
    expect(props.notice).toHaveBeenCalledWith(new Error("mkdir: permission denied"));
    expect(props.onClose).not.toHaveBeenCalled();
    expect(host.querySelector('[role="dialog"][aria-label="New task in a folder"]')).not.toBeNull();
    expect(waiting()).toEqual([false, false, false]);
    // Still open: the other way is there.
    vi.mocked(bridge.chooseFolder).mockResolvedValueOnce(`${HOME}/Desktop/Letters`);
    await act(async () => buttonByText(CHOOSE)!.click());
    expect(props.onPick).toHaveBeenCalledWith(`${HOME}/Desktop/Letters`, claim);
  });
});
