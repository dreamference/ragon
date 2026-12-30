// Texts made outside the page, in the page's language: what `ragon chat status`, `ragon signal status`
// and `ragon web devices` print (electron/src/nodes.ts `statusText`), a node's state and the hint about
// the network. Each line is found by its English form in i18n/outsideMessages.ts. A line that is not one
// of these stays as it came, and so do names, error reasons and commands. Without a language, and in
// English, the text is not touched at all.
import type { AdminLocale } from "./i18n";
import { desktopLine } from "./i18n/desktop";
import { outsideEnglish, type OutsideMessage } from "./i18n/outsideMessages";

type Values = Record<string, string>;
type Matcher = { key: OutsideMessage; pattern: RegExp };

const NUMBERS = new Set(["n", "count"]);
/** Places whose words are no free text: only these are taken for them. */
const PLACES: Record<string, string> = { messenger: "[A-Za-z]+", command: "`[^`]+`", name: "(?: `[^`]+`)?" };

/** The line a message prints, its places as named groups. The commands pad their columns, so any run of spaces matches. */
function matcher(key: OutsideMessage): Matcher {
  const source = outsideEnglish[key].split(/\{([A-Za-z]+)\}/).map((piece, index) => index % 2
    ? `(?<${piece}>${NUMBERS.has(piece) ? "\\d+" : PLACES[piece] ?? ".+?"})`
    : piece.replace(/[.*+?^${}()|[\]\\]/g, "\\$&").replace(/\s+/g, "\\s+")).join("");
  return { key, pattern: new RegExp(`^${source}$`, "u") };
}

const matchers = (...keys: OutsideMessage[]): Matcher[] => keys.map(matcher);

// The general forms come after the lines they would also match.
const LINES = matchers(
  "wifiHint", "statusNothing", "statusUnavailable", "bridgeOn", "bridgeOff", "telegramOn", "matrixOn", "matrixWaiting", "discordOn", "discordWaiting",
  "wechatOn", "wechatRefused", "wechatPaused", "wecomOn", "wecomTaken", "wecomRefused",
  "signalSeveral", "signalOne", "signalState", "signalMode", "signalAnswers", "signalPaired", "signalNotPaired",
  "signalWeb", "signalNoWeb", "signalAirgapped", "signalNoAirgap", "signalLast", "signalStrangers", "signalRefused",
  "signalError", "signalVersions", "signalRefresh", "noDevices", "messengerOff", "messengerOffStart",
);
const NODE_STATES = matchers("nodeLoading", "nodeReady", "nodeStopped");
const GATEWAYS = matchers("gatewayNoBridge", "gatewayConnected", "gatewayReconnecting", "gatewayLimit", "gatewayStopped", "gatewayNotYet");
const SIGNAL_STATES = matchers("stateRunning", "stateStarting", "stateStopped", "signalUnlinked", "signalNotSetUp", "stateNotRunning", "stateNeedsLink");
const LAST_MESSAGE = matchers("lastMessage", "noMessage");
const DEVICE_KINDS = matchers("deviceSync", "deviceNode", "devicePhone");
const SCOPES = matchers("scopeControl", "scopeWatch");
const TIMES = matchers("agoNow", "agoMinutes", "agoHours", "agoDays");

/** `text` in the language when it is one of `known`; as it came otherwise. */
function say(text: string, known: Matcher[], locale: AdminLocale): string {
  for (const { key, pattern } of known) {
    const found = pattern.exec(text);
    if (!found) continue;
    const values: Values = { ...found.groups };
    if (values.gateway) values.gateway = say(values.gateway, GATEWAYS, locale);
    if (values.state) values.state = say(values.state, SIGNAL_STATES, locale);
    // A command that ends with an error is named by its first line, which may be one of these.
    if (values.problem) values.problem = say(values.problem, LINES, locale);
    return desktopLine(key, locale, values);
  }
  return text;
}

const PAIR_ONE = /; pair one with (`[^`]+`)$/;
/** `ragon web devices`: id, name, what it is (nothing for a browser), what it may do, and two times. */
const DEVICE = /^(\S+ {2}.+ {2})(?:([a-z ]+), )?(control|watch), paired ([^,]+), last used ([^,]+)$/;
/** `ragon signal status` with several bridges: name, mode and user in columns, then the state and the last message. */
const BRIDGE = /^(\S+\s+\S+\s+\S+\s+)(running|starting|needs link|not running)(\s+)(last message \d+ min ago|no message yet)$/;

function sayLine(printed: string, locale: AdminLocale): string {
  const indent = /^\s*/.exec(printed)![0];
  const line = printed.slice(indent.length).trimEnd();
  return indent + sayWords(line, locale) + printed.slice(indent.length + line.length);
}

function sayWords(line: string, locale: AdminLocale): string {
  const device = DEVICE.exec(line);
  if (device) {
    const [, names, kind, scope, paired, used] = device;
    const what = [kind && say(kind, DEVICE_KINDS, locale), say(scope, SCOPES, locale),
      desktopLine("deviceUse", locale, { paired: say(paired, TIMES, locale), used: say(used, TIMES, locale) })];
    return names + what.filter(Boolean).join(", ");
  }
  const bridge = BRIDGE.exec(line);
  if (bridge) return bridge[1] + say(bridge[2], SIGNAL_STATES, locale) + bridge[3] + say(bridge[4], LAST_MESSAGE, locale);
  const pair = PAIR_ONE.exec(line);
  if (!pair) return say(line, LINES, locale);
  const first = line.slice(0, pair.index);
  const said = say(first, LINES, locale);
  return said + (said === first ? pair[0] : desktopLine("pairOne", locale, { command: pair[1] }));
}

/** A text of the launcher or the node locator, line by line in the page's language. */
export function outsideText(text: string, locale: AdminLocale | null): string {
  if (locale === null || locale === "en") return text;
  return text.split("\n").map((line) => sayLine(line, locale)).join("\n");
}

/** A node's state: a word of the node's own that this list does not know is shown as it came. */
export function nodeState(state: string, locale: AdminLocale | null): string {
  return locale === null || locale === "en" ? state : say(state, NODE_STATES, locale);
}
