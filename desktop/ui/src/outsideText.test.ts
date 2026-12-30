// The texts made outside the page (outsideText.ts): each English form is a line the launcher really
// prints, each is said in every language with its commands kept, and nothing else is touched.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

import { desktopMessages } from "./i18n/desktopMessages";
import { outsideEnglish, outsideMessages, type OutsideMessage } from "./i18n/outsideMessages";
import { nodeState, outsideText } from "./outsideText";

const root = resolve(__dirname, "../../..");
const read = (...files: string[]) => files.map((file) => readFileSync(resolve(root, file), "utf8")).join("\n");
const keys = Object.keys(outsideEnglish) as OutsideMessage[];
const languages = Object.keys(outsideMessages) as (keyof typeof outsideMessages)[];

/** One line of every kind the commands print, with the message (and the words inside it) that says it. */
const printed: [line: string, key: OutsideMessage, values?: Record<string, string>][] = [
  ["(nothing to report)", "statusNothing"],
  ["not available: spawn ragon ENOENT", "statusUnavailable", { problem: "spawn ragon ENOENT" }],
  ["Bridge: running", "bridgeOn"],
  ["Bridge: not running (`ragon chat start`)", "bridgeOff"],
  ["Telegram: off", "messengerOff", { messenger: "Telegram" }],
  ["Matrix: off (`ragon-admin matrix start`)", "messengerOffStart", { messenger: "Matrix", command: "`ragon-admin matrix start`" }],
  ["Telegram: on (less private), 2 paired user(s)", "telegramOn", { n: "2" }],
  ["Matrix: on (private), as @bot:example.org, 1 allowed user(s)", "matrixOn", { account: "@bot:example.org", n: "1" }],
  ["Matrix: configured, startup not confirmed (private), as @bot:example.org, 1 allowed user(s)", "matrixWaiting", { account: "@bot:example.org", n: "1" }],
  ["WeChat: on (Tencent reads the messages), 1 paired user(s)", "wechatOn", { n: "1" }],
  ["WeChat: This bridge is paused until 14:05.", "wechatPaused", { until: "14:05" }],
  ["WeCom: on (Tencent reads the messages), 4 paired member(s), 2 allowed group(s)", "wecomOn", { n: "4", count: "2" }],
  [outsideEnglish.wecomTaken, "wecomTaken"],
  [outsideEnglish.wecomRefused, "wecomRefused"],
  ["  mode:              linked", "signalMode", { mode: "linked" }],
  ["  answers with:      ana's ragon web", "signalAnswers", { user: "ana" }],
  ["  owner paired:      yes", "signalPaired"],
  ["  owner paired:      no (`ragon signal setup` shows a code to send)", "signalNotPaired"],
  ["  ragon web:          connected", "signalWeb"],
  ["  ragon web:          not answering", "signalNoWeb"],
  ["  air gap:           on: nothing is sent or answered", "signalAirgapped"],
  ["  air gap:           off", "signalNoAirgap"],
  ["  last message:      7 min ago", "signalLast", { n: "7" }],
  ["  strangers ignored: 3", "signalStrangers", { n: "3" }],
  ["  ⚠️  2 message(s) refused: the owner's safety number changed.", "signalRefused", { n: "2" }],
  ["  last error:        the socket closed", "signalError", { error: "the socket closed" }],
  ["  versions:          bridge 0.9.11, signal-cli 0.13.4", "signalVersions", { bridge: "0.9.11", cli: "0.13.4" }],
  ["  💡 This ragon-signal is 0.9.12; `ragon signal setup --refresh` installs it for the bridge.", "signalRefresh", { version: "0.9.12" }],
  ["Ragon over Signal: 2 bridges", "signalSeveral", { n: "2" }],
  ["`ragon signal status --name NAME` shows one in detail.", "signalOne"],
  ["No paired devices.", "noDevices"],
  ["Hint: Wi-Fi power saving is on for w0 (home), and it loses most of the multicast a node is found by. Turn it off: sudo iw dev w0 set power_save off", "wifiHint", { interfaces: "w0 (home)", commands: "sudo iw dev w0 set power_save off" }],
];

const fill = (text: string, values: Record<string, string> = {}) => text.replace(/\{(\w+)\}/g, (place, name: string) => values[name] ?? place);
const indent = (line: string) => /^\s*/.exec(line)![0];

describe("texts made outside the page", () => {
  it.each(printed)("says %s", (line, key, values) => {
    expect(outsideText(line, null)).toBe(line);
    expect(outsideText(line, "en")).toBe(line);
    for (const language of languages) expect(outsideText(line, language), language).toBe(indent(line) + fill(outsideMessages[language][key], values));
  });

  it("says the words inside a line: a gateway, a bridge's state, a pairing hint, a command that failed", () => {
    const pt = outsideMessages.pt;
    for (const [gateway, key, reason] of [
      ["stopped (the bridge is not running)", "gatewayNoBridge"], ["connected", "gatewayConnected"], ["reconnecting", "gatewayReconnecting"],
      ["stopped: a, b", "gatewayStopped", "a, b"], ["stopped by the identify limit: 100 today", "gatewayLimit", "100 today"], ["not connected yet", "gatewayNotYet"],
    ] as [string, OutsideMessage, string?][]) {
      expect(outsideText(`Discord: on (least private), gateway ${gateway}, 0 paired user(s), 7 connection(s) in the last 24 hours; pair one with \`ragon pair discord\``, "pt"))
        .toBe(fill(pt.discordOn, { gateway: fill(pt[key], { reason: reason ?? "" }), n: "0", count: "7" }) + fill(pt.pairOne, { command: "`ragon pair discord`" }));
      expect(outsideText(`Discord: configured (least private), gateway ${gateway}, 0 paired user(s), 7 connection(s) in the last 24 hours; pair one with \`ragon pair discord\``, "pt"))
        .toBe(fill(pt.discordWaiting, { gateway: fill(pt[key], { reason: reason ?? "" }), n: "0", count: "7" }) + fill(pt.pairOne, { command: "`ragon pair discord`" }));
    }
    for (const [state, key] of [["running", "stateRunning"], ["starting", "stateStarting"], ["stopped", "stateStopped"],
      [outsideEnglish.signalNotSetUp, "signalNotSetUp"], [outsideEnglish.signalUnlinked, "signalUnlinked"]] as [string, OutsideMessage][]) {
      expect(outsideText(`Ragon over Signal: ${state}`, "pt")).toBe(fill(pt.signalState, { name: "", state: pt[key] }));
      expect(outsideText(`Ragon over Signal \`work\`: ${state}`, "pt")).toBe(fill(pt.signalState, { name: " `work`", state: pt[key] }));
    }
    expect(outsideText("not available: Ragon over Signal: stopped", "pt"))
      .toBe(fill(pt.statusUnavailable, { problem: fill(pt.signalState, { name: "", state: pt.stateStopped }) }));
  });

  it("says a table of several bridges and a list of devices, names as they are", () => {
    const pt = outsideMessages.pt;
    expect(outsideText("  work         linked    ana          needs link  last message 5 min ago\n  home         ?         -            running     no message yet", "pt"))
      .toBe(`  work         linked    ana          ${pt.stateNeedsLink}  ${fill(pt.lastMessage, { n: "5" })}\n  home         ?         -            ${pt.stateRunning}     ${pt.noMessage}`);
    const device = (what: string[], paired: string, used: string) => [...what, fill(pt.deviceUse, { paired, used })].join(", ");
    expect(outsideText("a1  my  running, phone  phone bridge, control, paired 3 days ago, last used just now", "pt"))
      .toBe(`a1  my  running, phone  ${device([pt.devicePhone, pt.scopeControl], fill(pt.agoDays, { n: "3" }), pt.agoNow)}`);
    expect(outsideText("b2  tablet  watch, paired 2 h ago, last used 5 min ago", "pt"))
      .toBe(`b2  tablet  ${device([pt.scopeWatch], fill(pt.agoHours, { n: "2" }), fill(pt.agoMinutes, { n: "5" }))}`);
    expect(outsideText("c3  box  sync agent, control, paired 1 days ago, last used 1 days ago", "pt")).toContain(`c3  box  ${pt.deviceSync}, ${pt.scopeControl}, `);
    expect(outsideText("d4  box  automations hop, control, paired 1 days ago, last used 1 days ago", "pt")).toContain(`d4  box  ${pt.deviceNode}, ${pt.scopeControl}, `);
  });

  it("leaves what it does not know as it came", () => {
    for (const text of ["", "ragon chat status", "Signal: not set up", "Bridge: resting", "a new line; pair one with `x`", "x\r\n\ty  z"]) expect(outsideText(text, "pt")).toBe(text);
    expect(outsideText("ragon chat status\nBridge: running\nsomething new", "pt")).toBe(`ragon chat status\n${outsideMessages.pt.bridgeOn}\nsomething new`);
    expect([nodeState("ready", "pt"), nodeState("ready", null), nodeState("draining", "pt"), nodeState("", "pt")]).toEqual([outsideMessages.pt.nodeReady, "ready", "draining", ""]);
  });

  it("keeps the places and the commands of every text in every language", () => {
    const marks = (text: string) => (text.match(/\{\w+\}|`[^`]+`/g) ?? []).sort();
    for (const language of languages) for (const key of keys) {
      expect(marks(desktopMessages[language][key]), `${language} ${key}`).toEqual(marks(outsideEnglish[key]));
      // Nigerian Pidgin says one short text as English does.
      if (language !== "pcm") expect(outsideMessages[language][key], `${language} ${key}`).not.toBe(outsideEnglish[key]);
    }
  });

  it("knows every state a node announces", () => {
    const source = read("dreamference/node/node_service_file.py");
    expect(source).toContain('STOPPED: Final[str] = "stopped"');
    expect(source).toContain('STATES: Final[tuple] = (STOPPED, "loading", "ready")');
    for (const state of ["stopped", "loading", "ready"]) expect(nodeState(state, "pt")).not.toBe(state);
  });

  it("has the words the app, the launcher and the node locator print", () => {
    const sources: [string, string[]][] = [
      [read("desktop/electron/src/quick.ts"), ["quickKeys", "quickWayland", "quickTaken"]],
      [read("ragon-rs/node-locator/src/lib.rs"), ["wifiHint"]],
      [read("dreamference/node/node_service_file.py"), ["nodeLoading", "nodeReady", "nodeStopped"]],
      [read("desktop/electron/src/nodes.ts"), ["statusNothing", "statusUnavailable"]],
      [read("ragon-rs/web/src/cli.rs", "ragon-rs/web/static/i18n/en.json", "ragon-rs/web/src/auth.rs"), keys.filter((key) => /^(noDevices|device|scope|ago)/.test(key))],
      [read("ragon-rs/signal/src/cli.rs"), keys.filter((key) => /^(signal|state|lastMessage|noMessage)/.test(key))],
      [read("ragon-rs/chat/src/cli.rs", "ragon-rs/chat/src/store.rs", "ragon-rs/chat/src/lines.rs", "ragon-rs/chat/src/wecom.rs"), keys.filter((key) => /^(bridge|messenger|telegram|pairOne|matrix|discord|gateway|wechat|wecom)/.test(key))],
    ];
    expect(sources.flatMap(([, names]) => names).sort()).toEqual([...keys].sort());
    const flat = (text: string) => text.replace(/\s+/g, " ");
    const missing = sources.flatMap(([source, names]) => names.flatMap((name) => outsideEnglish[name as OutsideMessage]
      // The label and its value may be two strings of the source.
      .split(/\{\w+\}|: (?=yes|no\b|not |on\b|configured|off|running|connected|another|WeCom|This)/).map((piece) => piece.trim()).filter((piece) => /[A-Za-z]{2}/.test(piece))
      .filter((piece) => !flat(source).includes(piece)).map((piece) => `${name}: ${piece}`)));
    expect(missing).toEqual([]);
  });
});
