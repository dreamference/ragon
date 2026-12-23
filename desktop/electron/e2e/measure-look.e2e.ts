// The look in numbers: opens each surface against the scripted stand-in, light and dark, at 1x scale, and
// writes every visible element's computed style and box as <theme>-<state>.json beside a picture of the
// window. A tool, not a check: it runs only when RAGON_MEASURE_DIR names a folder. scripts/qa/desktop_look.py
// compares the numbers with a table of wanted values (tests/test_desktop_look.py).
//   RAGON_MEASURE_DIR=/tmp/look E2E_HEADLESS=1 npm run e2e -- measure-look --workers=4
//   RAGON_MEASURE_ONLY=search,account-menu limits it to those surfaces.
import fs from "node:fs";
import path from "node:path";
import { expect, test, type Page } from "@playwright/test";

import { closeLeftovers } from "./apps";
import { main, open, prefsFile } from "./backlog-session";

const dir = process.env.RAGON_MEASURE_DIR;
test.describe.configure({ mode: "parallel" });
test.afterEach(closeLeftovers);

type Step = ["click" | "try" | "hover" | "type" | "key", string] | ["wait" | "tab", number] | ["size", number, number];
const ASK: Step[] = [["key", "Alt+Shift+1"], ["wait", 300]];
const WORK: Step[] = [["key", "Alt+Shift+2"], ["wait", 300]];
const TASK: Step[] = [...WORK, ["click", "Fix the flaky retry test"], ["wait", 900], ["try", "Show as code"], ["wait", 500]];
const SETTINGS: Step[] = [...ASK, ["key", "Control+,"], ["wait", 700]];
const NARROW: Step[] = [["size", 800, 860]];
const page = (name: string): Step[] => [...SETTINGS, ["click", name], ["wait", 700]];

const STATES: Record<string, Step[]> = {
  "ask-home": ASK,
  "ask-thread": [...ASK, ["click", "Why does the GB10"], ["wait", 900]],
  "ask-composer-focus": [...ASK, ["click", "Message"]],
  "ask-composer-typed": [...ASK, ["click", "Message"], ["type", "Explain what stats.py does, in a few sentences"]],
  "ask-add-menu": [...ASK, ["click", "Add"]],
  "ask-model-menu": [...ASK, ["click", "Model and effort"]],
  "ask-project-menu": [...ASK, ["click", "Choose project"]],
  "ask-local-menu": [...ASK, ["click", "Local"]],
  "mode-menu": [...ASK, ["click", "Mode"]],
  "more-menu": [...ASK, ["click", "More"]],
  "account-menu": [...ASK, ["click", "Account"]],
  "status-menu": [...ASK, ["click", "Status"]],
  search: [...ASK, ["click", "Search"]],
  "search-hover": [...ASK, ["click", "Search"], ["wait", 300], ["hover", "New chat"]],
  "search-typed": [...ASK, ["click", "Search"], ["type", "GB10"], ["wait", 500]],
  "view-activity": [...ASK, ["click", "View activity"], ["hover", "Message"]],
  "activity-tooltip": [...ASK, ["hover", "View activity"], ["wait", 1000]],
  "sidebar-hidden": [...ASK, ["click", "Hide sidebar"]],
  "row-hover": [...ASK, ["hover", "Why does the GB10"], ["wait", 1200]],
  "row-selected-hover": [...ASK, ["click", "Why does the GB10"], ["wait", 900], ["hover", "New question"]],
  "button-hover-new": [...ASK, ["hover", "New question"]],
  "rail-hover-tooltip": [...ASK, ["hover", "Scheduled"], ["wait", 1200]],
  "focus-tab1": [...ASK, ["tab", 1]],
  "focus-tab3": [...ASK, ["tab", 3]],
  "focus-tab10": [...ASK, ["tab", 10]],
  scheduled: [...ASK, ["click", "Scheduled"], ["wait", 900]],
  customize: [...ASK, ["click", "Customize"], ["wait", 900]],
  "customize-plugins": [...ASK, ["click", "Customize"], ["wait", 900], ["click", "Plugins"], ["wait", 900]],
  activity: [...ASK, ["click", "More"], ["click", "Activity"], ["wait", 900]],
  "work-home": WORK,
  "work-new-project": [...WORK, ["click", "Add new project"]],
  "work-permissions-menu": [...WORK, ["click", "Change permissions"]],
  "work-thread-done": TASK,
  "work-status-menu": [...TASK, ["click", "Status"]],
  "work-thread-running": [...WORK, ["click", "Log every retry at debug level"], ["wait", 1200]],
  "work-review": [...TASK, ["click", "Review"], ["wait", 900]],
  "work-view-changes": [...TASK, ["click", "View changes"], ["wait", 900]],
  "work-msg-hover": [...TASK, ["hover", "Fork from here"], ["wait", 900]],
  "settings-general": SETTINGS,
  "settings-appearance": page("Appearance"),
  "settings-voice": page("Voice"),
  "settings-configuration": page("Configuration"),
  "settings-personalization": page("Personalization"),
  "settings-mini-pets": page("Mini & Pets"),
  "settings-keyboard-shortcuts": page("Keyboard shortcuts"),
  "settings-notifications": page("Notifications"),
  "settings-your-documents": page("Your documents"),
  "settings-browser": page("Browser"),
  "settings-profile": page("Profile"),
  "settings-connections": page("Connections"),
  "settings-import": page("Import"),
  "settings-git": page("Git"),
  "settings-worktrees": page("Worktrees"),
  "settings-hooks": page("Hooks"),
  "settings-archived-chats": page("Archived chats"),
  "narrow-ask-home": [...NARROW, ...ASK],
  "narrow-work-thread-done": [...NARROW, ...TASK],
};

/** Every visible element: tag, names, box and computed style; `p` is its parent's place in the list. */
const probe = () => {
  const props = ["fontFamily", "fontSize", "fontWeight", "lineHeight", "letterSpacing", "color", "backgroundColor", "backgroundImage",
    "borderTopLeftRadius", "borderTopWidth", "borderTopStyle", "borderTopColor", "borderBottomWidth", "borderBottomColor", "borderLeftWidth", "borderRightWidth",
    "boxShadow", "paddingTop", "paddingRight", "paddingBottom", "paddingLeft", "marginTop", "marginBottom", "gap", "display", "flexDirection",
    "maxWidth", "minHeight", "transitionDuration", "transitionTimingFunction", "animationName", "animationDuration", "opacity", "appearance",
    "outlineStyle", "outlineWidth", "outlineColor", "outlineOffset", "textDecorationLine", "textOverflow", "maskImage", "whiteSpace",
    "scrollbarWidth", "scrollbarColor"] as const;
  const list: Record<string, unknown>[] = [];
  const places = new Map<Element, number>();
  const style = (cs: CSSStyleDeclaration) => Object.fromEntries(props.map((p) => [p, cs[p]]));
  for (const el of document.querySelectorAll("body *")) {
    const r = el.getBoundingClientRect();
    if (r.width < 0.5 || r.height < 0.5 || r.bottom < 0 || r.right < 0 || r.left > innerWidth) continue;
    const cs = getComputedStyle(el);
    if (cs.visibility === "hidden" || cs.display === "none") continue;
    let up = el.parentElement;
    while (up && !places.has(up)) up = up.parentElement;
    const own = [...el.childNodes].filter((n) => n.nodeType === 3).map((n) => n.textContent).join("").trim().replace(/\s+/g, " ");
    const attrs = Object.fromEntries([...el.attributes].filter((a) => /^(role|aria-|title$|type$|placeholder$|disabled$|data-)/.test(a.name)).map((a) => [a.name, a.value.slice(0, 120)]));
    const place = list.length;
    places.set(el, place);
    list.push({ t: el.tagName.toLowerCase(), c: el.getAttribute("class") ?? "", x: own.slice(0, 160), a: attrs, p: up ? places.get(up) : -1,
      r: [r.x, r.y, r.width, r.height].map((n) => Math.round(n * 10) / 10), s: style(cs) });
    if (el.tagName === "svg") Object.assign(list[place], { stroke: cs.strokeWidth, fill: cs.fill });
    if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) Object.assign(list[place], { placeholder: getComputedStyle(el, "::placeholder").color, checked: (el as HTMLInputElement).checked });
    for (const pseudo of ["::before", "::after"]) {
      const ps = getComputedStyle(el, pseudo);
      if (ps.content === "none" || ps.content === "normal" || ps.display === "none") continue;
      list.push({ t: pseudo, c: "", x: ps.content.slice(0, 40), a: {}, p: place, r: [0, 0, parseFloat(ps.width) || 0, parseFloat(ps.height) || 0],
        s: { ...style(ps), left: ps.left, right: ps.right } });
    }
  }
  const root = getComputedStyle(document.documentElement);
  const vars: Record<string, string> = {};
  const rules: string[] = [];
  const walk = (all: CSSRuleList) => { for (const rule of all) {
    if (rule instanceof CSSStyleRule) {
      for (const name of rule.style) if (name.startsWith("--")) vars[name] = root.getPropertyValue(name).trim();
      if (/scrollbar|:active|:focus|::placeholder/.test(rule.selectorText)) rules.push(rule.cssText.slice(0, 400));
    } else if (rule instanceof CSSKeyframesRule) rules.push(`@keyframes ${rule.name}`);
    if ("cssRules" in rule) walk((rule as CSSGroupingRule).cssRules);
  } };
  for (const sheet of document.styleSheets) { try { walk(sheet.cssRules); } catch { /* another origin's sheet */ } }
  return { width: innerWidth, height: innerHeight, scale: devicePixelRatio, theme: document.documentElement.dataset.theme, els: list, vars, rules };
};

/** The middle of the visible control called `label`: exact name first, then a name that starts with it. */
async function middle(win: Page, label: string): Promise<{ x: number; y: number } | null> {
  return win.evaluate((want) => {
    const names = (el: Element) => [el.getAttribute("aria-label"), el.getAttribute("title"), ((el as HTMLElement).innerText ?? "").trim().split("\n")[0]]
      .filter(Boolean).map((name) => name!.trim());
    const all = [...document.querySelectorAll("button,a,[role],input,textarea,summary,label,[tabindex],h1,h2,h3,span,div")].filter((el) => {
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0 && getComputedStyle(el).visibility !== "hidden";
    });
    let hits = all.filter((el) => names(el).includes(want));
    if (!hits.length) hits = all.filter((el) => names(el).some((name) => name.startsWith(want)));
    const el = hits.find((hit) => hit.matches("button,a,[role^=menuitem],[role=tab],[role=option],input,textarea,summary,label")) ?? hits[0];
    if (!el) return null;
    el.scrollIntoView({ block: "nearest" });
    const r = el.getBoundingClientRect();
    return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
  }, label);
}

async function take(win: Page, steps: Step[], resize: (width: number, height: number) => Promise<void>): Promise<void> {
  for (const [kind, value, height] of steps) {
    if (kind === "wait") await win.waitForTimeout(value as number);
    else if (kind === "size") await resize(value as number, height as number);
    else if (kind === "key") await win.keyboard.press(value as string);
    else if (kind === "type") await win.keyboard.type(value as string);
    else if (kind === "tab") for (let i = 0; i < (value as number); i++) await win.keyboard.press("Tab");
    else {
      const at = await middle(win, value as string);
      if (!at && kind === "try") continue;
      if (!at) throw new Error(`no control is called "${value}"`);
      await win.mouse.move(at.x, at.y);
      if (kind !== "hover") await win.mouse.click(at.x, at.y);
      await win.waitForTimeout(250);
    }
  }
  await win.waitForTimeout(350);
}

const only = process.env.RAGON_MEASURE_ONLY?.split(",").filter(Boolean);
// Without the folder there is no test at all, so a normal run has nothing to skip.
const names = dir && fs.existsSync(main) ? Object.keys(STATES).filter((name) => !only?.length || only.includes(name)) : [];
const PER_APP = 9;
const MOTION = ["transitionDuration", "transitionTimingFunction", "animationName", "animationDuration"];
for (const theme of ["light", "dark"] as const) for (let from = 0; from < names.length; from += PER_APP) {
  const some = names.slice(from, from + PER_APP);
  test(`${theme}: ${some.join(", ")}`, async () => {
    test.setTimeout(240_000);
    fs.mkdirSync(dir!, { recursive: true });
    const { app, page: win, close } = await open({ prepare: (home) => {
      fs.mkdirSync(path.dirname(prefsFile(home)), { recursive: true });
      fs.writeFileSync(prefsFile(home), JSON.stringify({ theme }));
    } });
    const resize = (width: number, height: number) => app.evaluate(({ BrowserWindow }, size) => {
      BrowserWindow.getAllWindows()[0].setContentSize(size.width, size.height);
    }, { width, height });
    const still = (reduce: boolean) => win.emulateMedia({ reducedMotion: reduce ? "reduce" : "no-preference", colorScheme: theme });
    const missed: string[] = [];
    try {
      await win.waitForFunction((wanted) => document.documentElement.dataset.theme === wanted, theme);
      for (const name of some) {
        await resize(1280, 860);
        await win.mouse.move(640, 5);
        await still(true);
        await win.reload();
        await win.locator(".sidebar-toggle").waitFor({ timeout: 20_000 });
        await win.waitForTimeout(500);
        // The last surface's choices are remembered and arrive after the first paint: the sidebar and its chats come back first.
        await expect.poll(async () => {
          for (const left of ["Show sidebar", "Turn off activity view"]) {
            const button = win.getByRole("button", { name: left, exact: true });
            if (await button.count()) await button.click();
          }
          return win.locator(".thread").first().isVisible();
        }, { timeout: 20_000, intervals: [500] }).toBe(true);
        await win.waitForTimeout(400);
        try { await take(win, STATES[name], resize); } catch (error) { missed.push(`${theme}-${name}: ${(error as Error).message.split("\n")[0]}`); }
        const found = await win.evaluate(probe);
        await win.screenshot({ path: path.join(dir!, `${theme}-${name}.png`) });
        // Only the durations are read with motion on: a hidden window can hold a transition at its first frame.
        await still(false);
        const moving = await win.evaluate(probe);
        const twins = (els: typeof found.els) => {
          const seen = new Map<string, number>();
          return els.map((el) => { const key = `${el.t}|${el.c}|${el.x}`; seen.set(key, (seen.get(key) ?? 0) + 1); return `${key}|${seen.get(key)}`; });
        };
        const same = new Map(twins(moving.els).map((key, place) => [key, moving.els[place]]));
        for (const [place, key] of twins(found.els).entries()) {
          const el = found.els[place], twin = same.get(key);
          for (const prop of MOTION) (el.s as Record<string, string>)[prop] = twin ? (twin.s as Record<string, string>)[prop] : "";
        }
        fs.writeFileSync(path.join(dir!, `${theme}-${name}.json`), JSON.stringify(found));
      }
    } finally { await close(); }
    if (missed.length) throw new Error(missed.join("\n"));
  });
}
