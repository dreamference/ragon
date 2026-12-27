// Settings as a page, page by page (specs/DREAMFERENCE_APP_UI_MATCH.md R17, R29-R35).
// Needs a display and the Vite build (`npm run package` first); on a box with none, run it under xvfb-run elsewhere.
//   npm run e2e -- settings-page
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { closeLeftovers } from "./apps";
import { main, open, readPrefs } from "./backlog-session";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

test("R17: Ctrl+, shows the Settings navigation in the sidebar, grouped, and its search narrows it", async () => {
  const { page, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    const nav = page.getByRole("navigation", { name: "Settings pages" });
    await expect(nav).toBeVisible();
    await expect(page.getByRole("dialog", { name: "Settings" })).toHaveCount(0);
    await expect(page.locator("aside.sidebar").getByRole("navigation", { name: "Settings pages" })).toBeVisible();
    const headings = await nav.getByRole("heading").allTextContents();
    expect(headings).toEqual(expect.arrayContaining(["Personal", "Coding", "Archived"]));
    expect(headings.indexOf("Personal")).toBeLessThan(headings.indexOf("Coding"));
    expect(headings.indexOf("Coding")).toBeLessThan(headings.indexOf("Archived"));
    await page.getByRole("searchbox", { name: "Search settings" }).fill("worktree");
    await expect(nav.getByRole("button")).toHaveText(["Worktrees"]);
    await page.keyboard.press("Escape");
    await expect(page.getByRole("navigation", { name: "Settings pages" })).toHaveCount(0);
  } finally {
    await close();
  }
});

test("Settings' text fields hold 13 px text, and the shortcuts' search field is 32 px high with its button inside it (tracker #79)", async () => {
  const { page, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    const go = async (name: string) => { await page.locator(".settings-nav").getByRole("button", { name, exact: true }).click(); };
    await go("Git");
    const fields = page.locator(".setting-control :is(input:not([type]), input[type=text], textarea)");
    await fields.first().waitFor();
    expect([...new Set(await fields.evaluateAll((all) => all.map((one) => getComputedStyle(one).fontSize)))]).toEqual(["13px"]);
    await go("Keyboard shortcuts");
    const field = (await page.locator(".shortcut-find input").boundingBox())!;
    const button = (await page.locator(".shortcut-find > button").first().boundingBox())!;
    const icon = (await page.locator(".shortcut-find > svg").first().boundingBox())!;
    expect([field.height, button.y - field.y, icon.y + icon.height / 2 - field.y]).toEqual([32, 2, 16]);
  } finally { await close(); }
});

test("R17: the rail stays beside Settings, its menu opens over the page, and a tile leaves Settings", async () => {
  const { page, close } = await open();
  try {
    const settings = page.getByRole("region", { name: "Settings" });
    const rail = page.locator(".rail");
    for (const hidden of [false, true]) {
      if (hidden) await page.getByRole("button", { name: "Hide sidebar" }).click();
      await page.keyboard.press("ControlOrMeta+,");
      await expect(settings).toBeVisible();
      expect((await rail.boundingBox())?.x).toBe(0);
      expect((await settings.boundingBox())?.x).toBe(52);
      await rail.getByRole("button", { name: "More" }).click();
      await page.locator(".rail-menu").getByRole("menuitem", { name: "Activity" }).click({ trial: true });
      await page.keyboard.press("Escape");
      await expect(page.locator(".rail-menu")).toHaveCount(0);
      await expect(settings).toBeVisible();
      // The page beside the rail takes the pointer, not the chats under it.
      await settings.getByRole("button", { name: "Appearance" }).click();
      await expect(settings.getByRole("heading", { name: "Appearance" })).toBeVisible();
      await rail.getByRole("button", { name: "Scheduled" }).click();
      await expect(settings).toHaveCount(0);
      await rail.getByRole("button", { name: "Home" }).click();
    }
  } finally {
    await close();
  }
});

test("Settings stands in the window's frame: its list and its page have the boxes of the chats and the pane (tracker #79)", async () => {
  const { page, close } = await open();
  try {
    const drawn = (selector: string) => page.locator(selector).evaluate((el) => {
      const { x, y, width, height } = el.getBoundingClientRect();
      const { backgroundColor, borderTopColor, borderTopWidth, borderTopLeftRadius, borderBottomRightRadius } = getComputedStyle(el);
      return { box: [x, y, width, height].map(Math.round), backgroundColor, borderTopColor, borderTopWidth, borderTopLeftRadius, borderBottomRightRadius };
    });
    const chats = await drawn(".sidebar > .sidebar-body");
    const pane = await drawn(".thread-pane");
    expect(pane.borderTopLeftRadius).toBe("10px");
    await page.keyboard.press("ControlOrMeta+,");
    await expect(page.locator(".settings-view")).toBeVisible();
    expect(await drawn(".settings-sidebar")).toEqual(chats);
    expect(await drawn(".settings-page")).toEqual(pane);
    // The search field is a grey pill without a line, and a group's name is as large as its pages.
    const field = await page.locator(".settings-search input").evaluate((el) => { const s = getComputedStyle(el); return [s.borderTopColor, s.backgroundColor]; });
    expect(field[0]).toBe("rgba(0, 0, 0, 0)");
    expect(field[1]).not.toBe("rgb(255, 255, 255)");
    expect(await page.locator(".settings-group-name").first().evaluate((el) => getComputedStyle(el).fontSize)).toBe("14px");
    expect(await page.locator(".settings-nav button:not(.selected)").first().evaluate((el) => getComputedStyle(el).color)).toBe(await page.locator(".settings-nav button.selected").evaluate((el) => getComputedStyle(el).color));
  } finally {
    await close();
  }
});

test("every page of Settings starts 40 px under its heading, and its plain buttons have one shape and stand apart (tracker #79)", async () => {
  const { page, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    const names = await page.locator(".settings-nav button").allTextContents();
    const odd: string[] = [];
    let seen = 0;
    for (const name of names) {
      await page.locator(".settings-nav").getByRole("button", { name, exact: true }).click();
      await page.waitForTimeout(250);
      const found = await page.locator(".settings-page button:not([class])").evaluateAll((all) => all.filter((el) => el.checkVisibility() && !el.closest(".segmented")).map((el) => {
        const s = getComputedStyle(el);
        return [el.textContent, [Math.round(el.getBoundingClientRect().height), s.borderTopColor, s.borderTopLeftRadius, s.fontSize, s.backgroundColor === "rgb(255, 255, 255)" ? "white" : "grey"].join(" ")];
      }));
      seen += found.length;
      // Under the heading, or under the line of help which belongs to it, the first block starts at one distance.
      const gap = await page.locator(".settings-page").evaluate((el) => {
        const flat = [...el.children].flatMap((child) => child.matches(".extensions-embedded") ? [...child.children] : [child]).filter((child) => (child as HTMLElement).checkVisibility());
        const head = flat.findIndex((child) => child.matches("h3"));
        if (head < 0) return 40;
        const last = flat[head + 1]?.matches("p, .page-subtitle") ? head + 1 : head;
        return Math.round(flat[last + 1].getBoundingClientRect().top - flat[last].getBoundingClientRect().bottom);
      });
      if (gap !== 40) odd.push(`${name}: the first block is ${gap} px under the heading`);
      const near = await page.locator(".settings-page button:not([class]) + button:not([class])").evaluateAll((all) => all.filter((el) => el.checkVisibility() && !el.closest(".segmented") && el.getBoundingClientRect().left - el.previousElementSibling!.getBoundingClientRect().right < 6 && el.getBoundingClientRect().top === el.previousElementSibling!.getBoundingClientRect().top).map((el) => el.textContent));
      odd.push(...near.map((text) => `${name}: ${text} touches the button before it`));
      odd.push(...found.filter(([, look]) => look !== "28 rgba(0, 0, 0, 0) 12.5px 13px grey").map(([text, look]) => `${name}: ${text}: ${look}`));
    }
    expect(seen).toBeGreaterThan(5);
    expect(odd).toEqual([]);
  } finally {
    await close();
  }
});

test("R29: General holds the file and terminal destinations and a Notifications group; no Notifications or Project page", async () => {
  const { page, home, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    const settings = page.getByRole("region", { name: "Settings" });
    await expect(settings.getByRole("combobox", { name: "Default file open destination" })).toBeVisible();
    await settings.getByRole("combobox", { name: "Default terminal location" }).selectOption("tabs");
    await expect.poll(() => readPrefs(home).terminalPlace).toBe("tabs");
    const change = settings.getByRole("button", { name: "Change the terminal shell" });
    expect((await change.boundingBox())?.height).toBe(28);
    await change.click();
    await settings.getByRole("textbox", { name: "Terminal shell" }).fill("/bin/sh");
    await page.keyboard.press("Enter");
    await expect.poll(() => readPrefs(home).terminalShell).toBe("/bin/sh");
    await expect(settings.locator("code.setting-path", { hasText: "/bin/sh" })).toBeVisible();
    const nav = page.getByRole("navigation", { name: "Settings pages" });
    await expect(nav.getByRole("button", { name: "Project and terminal" })).toHaveCount(0);
    // Owner answer 12: the notices have a page of their own, with the messenger bridges.
    await nav.getByRole("button", { name: "Notifications", exact: true }).click();
    const group = settings.getByRole("group", { name: "On this computer" });
    await expect(group.getByRole("combobox", { name: "Turn completion notifications" })).toBeVisible();
    await expect(settings.getByRole("group", { name: "Messenger bridges" })).toBeVisible();
    await nav.getByRole("button", { name: "Connections", exact: true }).click();
    await expect(settings.getByRole("group", { name: "Pairing and remote access" })).toBeVisible();
  } finally {
    await close();
  }
});

test("R30: Appearance has Mode, Theme, Accent, Background, Foreground, Font in that order", async () => {
  const { page, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Appearance" }).click();
    const settings = page.getByRole("region", { name: "Settings" });
    await expect(settings.getByRole("radiogroup", { name: "Mode", exact: true }).getByRole("radio")).toHaveText([/System/, /Light/, /Dark/]);
    expect(await settings.locator("legend").allTextContents()).toEqual(["Mode", "Theme"]);
    const rows = await settings.getByRole("group", { name: "Theme" }).locator(".setting-title").allTextContents();
    expect(rows).toEqual(["Theme file", "Accent", "Background", "Foreground", "Interface font", "Code font"]);
    // Mode's tiles are small windows, and the rest waits behind Advanced (tracker #968).
    expect(await settings.locator(".theme-tile").first().boundingBox()).toMatchObject({ width: 80, height: 60 });
    await expect(settings.getByLabel(/A font made for reading/)).toBeHidden();
    await expect(settings.getByLabel("Text colour")).toHaveCount(0);
  } finally {
    await close();
  }
});

test("R32: Configuration opens config.toml and offers approval policy and sandbox settings", async () => {
  const { app, page, close } = await open();
  try {
    await app.evaluate(({ shell }) => {
      const g = globalThis as unknown as { opened: string[] };
      g.opened = [];
      shell.openPath = async (file: string) => { g.opened.push(file); return ""; };
    });
    await page.keyboard.press("ControlOrMeta+,");
    await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Configuration" }).click();
    const settings = page.getByRole("region", { name: "Settings" });
    await settings.getByRole("button", { name: "Open config.toml" }).click();
    await expect.poll(() => app.evaluate(() => (globalThis as unknown as { opened: string[] }).opened.some((file) => file.endsWith("config.toml")))).toBe(true);
    await expect(settings.getByRole("combobox", { name: "Approval policy" }).locator("option")).toHaveText(["On request", "Never ask"]);
    await expect(settings.getByRole("combobox", { name: "Sandbox settings" }).locator("option", { hasText: "Read only" })).toHaveCount(1);
  } finally {
    await close();
  }
});

test("R33: Personalization holds Memory, then Custom instructions; there is no Memories page", async () => {
  const { page, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    const nav = page.getByRole("navigation", { name: "Settings pages" });
    await expect(nav.getByRole("button", { name: "Memories" })).toHaveCount(0);
    await nav.getByRole("button", { name: "Personalization" }).click();
    const settings = page.getByRole("region", { name: "Settings" });
    await expect(settings.getByRole("heading", { level: 4 })).toHaveText(["Memory", "Custom instructions"]);
  } finally {
    await close();
  }
});

test("personal instructions ask on every Escape and keep the draft when declined", async () => {
  const { page, close } = await open({
    prepare: (home) => fs.writeFileSync(path.join(home, ".ragon", "AGENTS.md"), "Saved instructions"),
  });
  try {
    await page.keyboard.press("ControlOrMeta+,");
    const nav = page.getByRole("navigation", { name: "Settings pages" });
    await nav.getByRole("button", { name: "Personalization" }).click();
    const edit = page.getByRole("button", { name: "Edit the personal instructions" });
    await expect(edit).toHaveText("Edit");
    await edit.click();
    const dialog = page.getByRole("dialog", { name: "Personal instructions" });
    const text = dialog.getByRole("textbox");
    await text.fill("Unsaved instructions");

    const questions: string[] = [];
    page.on("dialog", async (prompt) => {
      questions.push(prompt.message());
      if (questions.length <= 3) await prompt.dismiss();
      else await prompt.accept();
    });
    for (let attempt = 1; attempt <= 3; attempt++) {
      await page.keyboard.press("Escape");
      await expect.poll(() => questions.length).toBe(attempt);
      expect(questions[attempt - 1]).toBe("Close without saving what you wrote?");
      await expect(dialog).toBeVisible();
      await expect(text).toHaveValue("Unsaved instructions");
    }

    await page.keyboard.press("Escape");
    await expect.poll(() => questions.length).toBe(4);
    await expect(dialog).toHaveCount(0);
    await edit.click();
    await expect(text).toHaveValue("Saved instructions");
  } finally {
    await close();
  }
});

for (const { section, button, title } of [
  { section: "Personalization", button: "Edit the personal instructions", title: "Personal instructions" },
  { section: "Voice", button: "Manage the words", title: "Words to spell as written" },
]) {
  test(`${title} asks on Escape after clicking the note`, async () => {
    const { page, close } = await open();
    try {
      await page.keyboard.press("ControlOrMeta+,");
      const nav = page.getByRole("navigation", { name: "Settings pages" });
      await nav.getByRole("button", { name: section }).click();
      await page.getByRole("button", { name: button }).click();
      const dialog = page.getByRole("dialog", { name: title });
      const text = dialog.getByRole("textbox");
      await text.fill("Unsaved text");

      const questions: string[] = [];
      page.on("dialog", async (prompt) => {
        questions.push(prompt.message());
        await prompt.dismiss();
      });
      await dialog.locator(".dialog-note").click();
      // Some Chromium builds leave focus on the modal after the click.
      await page.evaluate(() => {
        if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
      });
      expect(await page.evaluate(() => document.activeElement === document.body)).toBe(true);
      await page.keyboard.press("Escape");
      await expect.poll(() => questions, { message: "Escape with focus on the page must ask about the draft" })
        .toEqual(["Close without saving what you wrote?"]);
      await expect(text).toHaveValue("Unsaved text");
      // Dispatch the renderer event an input method delivers while composing.
      await text.focus();
      await text.dispatchEvent("keydown", { key: "Escape", isComposing: true });
      expect(questions).toHaveLength(1);
      await expect(text).toHaveValue("Unsaved text");
      await dialog.getByRole("button", { name: "Save" }).click();
      await expect(dialog).toHaveCount(0);
      await page.getByRole("button", { name: button }).click();
      await expect(text).toHaveValue("Unsaved text");
    } finally {
      await close();
    }
  });
}

test("the dictation dictionary can reopen after a native dialog close", async () => {
  const { page, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    const nav = page.getByRole("navigation", { name: "Settings pages" });
    await nav.getByRole("button", { name: "Voice" }).click();
    const manage = page.getByRole("button", { name: "Manage the words" });
    await manage.click();
    const dialog = page.getByRole("dialog", { name: "Words to spell as written" });
    const text = dialog.getByRole("textbox");
    await text.fill("A disposable draft");
    // Bypass the app's dismissal handler to exercise the browser's close event.
    await dialog.evaluate((element: HTMLDialogElement) => element.close());
    await manage.click();
    await expect(dialog).toBeVisible();
    await expect(text).toHaveValue("");
    await text.fill("A saved word");
    await dialog.getByRole("button", { name: "Save" }).click();
    await expect(page.getByRole("group", { name: "Dictionary" })).toContainText("1 word, given to dictation");
    await manage.click();
    await expect(text).toHaveValue("A saved word");
  } finally {
    await close();
  }
});

test("R34: shortcuts are searched by name or by recorded keys, with several keys per action", async () => {
  const { page, home, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Keyboard shortcuts" }).click();
    const settings = page.getByRole("region", { name: "Settings" });
    const search = settings.getByRole("searchbox", { name: "Search shortcuts" });
    await search.fill("sidebar");
    await expect(settings.locator("tr", { hasText: "Toggle sidebar" })).toBeVisible();
    await search.fill("");
    await settings.getByRole("button", { name: "Record keys" }).click();
    await page.keyboard.press("ControlOrMeta+Shift+S");
    const row = settings.locator("tbody tr");
    await expect(row).toHaveCount(1);
    await expect(row).toContainText("Toggle sidebar");
    await search.fill("sidebar");
    const sidebar = settings.locator("tr", { hasText: "Toggle sidebar" });
    await expect(sidebar.getByRole("button", { name: "Edit" }).first()).toBeVisible();
    await expect(sidebar.getByRole("button", { name: "Delete" }).first()).toBeVisible();
    await sidebar.getByRole("button", { name: "Add a key" }).click();
    await page.keyboard.press("ControlOrMeta+Alt+Y");
    await expect(sidebar.locator("kbd")).toHaveCount(3);
    // The preferences file is written a moment after the key is recorded.
    // (a loaded machine takes longer than expect.poll's default five seconds, which is what made this fail)
    await expect.poll(() => { try { return (readPrefs(home).keyOverrides as Record<string, string[]>).toggleSidebar?.length; } catch { return -1; } }, { timeout: 30_000, intervals: [250, 500, 1000] }).toBe(3);
  } finally {
    await close();
  }
});

test("R35: Git and Worktrees use Codex's labels in Codex's order", async () => {
  const { page, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    const nav = page.getByRole("navigation", { name: "Settings pages" });
    const settings = page.getByRole("region", { name: "Settings" });
    await nav.getByRole("button", { name: "Git" }).click();
    const git = await settings.innerText();
    const at = ["Branch prefix", "Always force push", "Commit instructions", "Pull request instructions"].map((label) => git.indexOf(label));
    expect(at.every((index) => index >= 0)).toBe(true);
    expect([...at].sort((a, b) => a - b)).toEqual(at);
    await nav.getByRole("button", { name: "Worktrees" }).click();
    const worktrees = await settings.innerText();
    expect(worktrees.indexOf("Automatically delete")).toBeGreaterThanOrEqual(0);
    expect(worktrees.indexOf("Automatically delete")).toBeLessThan(worktrees.indexOf("Auto-delete limit"));
  } finally {
    await close();
  }
});


test("desktop control is hidden and refused with remote sessions off", async () => {
  const { page, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Connections" }).click();
    await expect(page.getByRole("group", { name: "Pairing and remote access" })).toBeVisible();
    await expect(page.getByRole("group", { name: "Control this computer" })).toHaveCount(0);
    const refusal = await page.evaluate(async () => {
      try {
        const bridge = (window as Window & { electronBridge: { sendMessageFromView(message: object): Promise<unknown> } }).electronBridge;
        await bridge.sendMessageFromView({ type: "remote-sessions", action: "enable" });
        return "";
      } catch (error) {
        return String(error);
      }
    });
    expect(refusal).toContain("switched off");
  } finally {
    await close();
  }
});

/** A relay on loopback: a computer's app-server links to it, and a second device is let in only while one is. */
async function relay(): Promise<{ port: number; device: () => Promise<string>; close: () => void }> {
  const hosts = new Set<net.Socket>();
  const sockets = new Set<net.Socket>();
  const server = net.createServer((socket) => {
    sockets.add(socket);
    socket.on("error", () => {}).on("close", () => { hosts.delete(socket); sockets.delete(socket); });
    socket.on("data", (data) => {
      if (String(data) === "host\n") hosts.add(socket);
      else socket.end(hosts.size ? "attached" : "refused");
    });
  });
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
  const { port } = server.address() as net.AddressInfo;
  return {
    port,
    device: () => new Promise((answer, fail) => {
      let said = "";
      net.connect(port, "127.0.0.1", function (this: net.Socket) { this.write("device\n"); })
        .on("data", (data) => { said += String(data); }).on("end", () => answer(said)).on("error", fail);
    }),
    close: () => { server.close(); for (const socket of sockets) socket.destroy(); },
  };
}

/** One computer with remote sessions: `start` opens the app on the same HOME, with the release switch as given. */
async function computer() {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-remote-session-"));
  const home = path.join(folder, "home");
  const state = path.join(folder, "relay");
  const link = await relay();
  return {
    state,
    device: link.device,
    remove: () => {
      link.close();
      fs.rmSync(folder, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
    },
    start: async (released: boolean) => {
      const started = await open({
        home,
        env: { RAGON_STAND_IN_REMOTE_SESSIONS: state, RAGON_STAND_IN_RELAY: String(link.port) },
        prepare: () => {
          const config = path.join(home, ".ragon", "config.toml");
          fs.mkdirSync(path.dirname(config), { recursive: true });
          fs.writeFileSync(config, `[features]\nremote_sessions = ${released}\n`);
        },
      });
      const { page } = started;
      await page.keyboard.press("ControlOrMeta+,");
      await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Connections" }).click();
      await expect(page.getByRole("group", { name: "Pairing and remote access" })).toBeVisible();
      const controls = page.getByRole("group", { name: "Control this computer" });
      return { close: started.close, controls, access: controls.getByRole("checkbox", { name: "Allow remote control" }) };
    },
  };
}

test("desktop control shows pairing, lists and revokes devices, and stays disabled after restart", async () => {
  const { state, device, start, remove } = await computer();
  try {
    const { close, controls, access } = await start(true);
    try {
      await expect(access).not.toBeChecked();
      expect(await device()).toBe("refused");
      // The switch shows what the app-server says, so the box flips after the click, not during it.
      await access.click();
      await expect(access).toBeChecked();
      await expect(controls.getByRole("status")).toHaveText("Connected");
      await expect.poll(device).toBe("attached");
      await controls.getByRole("button", { name: "Get pairing code" }).click();
      await expect(controls.getByText("ABCD-EFGH")).toBeVisible();
      fs.writeFileSync(state + ".paired", "");
      await expect(controls.getByText("Second device")).toBeVisible();
      await controls.getByRole("button", { name: "Revoke Second device" }).click();
      await expect(controls.getByText("No paired devices.")).toBeVisible();
      await access.click();
      await expect(access).not.toBeChecked();
      await expect(controls.getByRole("status")).toHaveText("Disabled");
      await expect.poll(device).toBe("refused");
    } finally {
      await close();
    }

    const restarted = await start(true);
    try {
      await expect(restarted.controls.getByRole("status")).toHaveText("Disabled");
      await expect(restarted.access).not.toBeChecked();
      expect(await device()).toBe("refused");
    } finally {
      await restarted.close();
    }
  } finally {
    remove();
  }
});

test("a computer that was controllable stops being so when remote sessions are switched off", async () => {
  const { device, start, remove } = await computer();
  try {
    const enabled = await start(true);
    try {
      await enabled.access.click();
      await expect(enabled.access).toBeChecked();
      await expect.poll(device).toBe("attached");
    } finally {
      await enabled.close();
    }

    const off = await start(false);
    try {
      await expect(off.controls).toHaveCount(0);
      expect(await device()).toBe("refused");
    } finally {
      await off.close();
    }

    // Its own setting was kept, so only the release switch refused the device.
    const on = await start(true);
    try {
      await expect(on.access).toBeChecked();
      await expect.poll(device).toBe("attached");
    } finally {
      await on.close();
    }
  } finally {
    remove();
  }
});

test("Settings › Browser › Clear empties the preview's own session and nothing of the app's other sessions (tracker #3229)", async () => {
  const { app, page, close } = await open();
  try {
    // Three cookies in the real Electron sessions: one in the preview's partition (what a previewed page would hold),
    // one in another persistent partition and one in the app's default session, both of which the button must leave alone.
    const set = (partition: string | null, name: string) => app.evaluate(async ({ session }, args) => {
      const target = args.partition ? session.fromPartition(args.partition) : session.defaultSession;
      await target.cookies.set({ url: "http://127.0.0.1/", name: args.name, value: "kept", expirationDate: Math.floor(Date.now() / 1000) + 3600 });
    }, { partition, name });
    const names = (partition: string | null) => app.evaluate(async ({ session }, name) => {
      const target = name ? session.fromPartition(name) : session.defaultSession;
      return (await target.cookies.get({})).map((cookie) => cookie.name);
    }, partition);
    await set("persist:ragon-preview", "preview-cookie");
    await set(null, "app-cookie");
    await set("persist:ragon-other", "other-cookie");
    expect(await names("persist:ragon-preview")).toEqual(["preview-cookie"]);

    await page.keyboard.press("ControlOrMeta+,");
    await page.locator(".settings-nav").getByRole("button", { name: "Browser", exact: true }).click();
    await page.getByRole("button", { name: "Clear the preview's cookies, storage and cache" }).click();
    await expect(page.getByText("The preview's cookies, storage and cache are cleared.")).toBeVisible();
    await expect.poll(() => names("persist:ragon-preview")).toEqual([]);
    expect(await names(null)).toEqual(["app-cookie"]);
    expect(await names("persist:ragon-other")).toEqual(["other-cookie"]);
  } finally {
    await close();
  }
});
