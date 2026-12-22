/**
 * Version compatibility between the extension and `ragon` (spec IE-5).
 *
 * Equal versions pass silently. A different `ragon` that still speaks the extension's protocol
 * gives a warning and the extension keeps working. A protocol break, or a version the extension
 * cannot read, gives one sentence and the extension refuses to start the session.
 * The check is pure: the caller reads the version from `ragon --version` or the `initialize`
 * reply's user agent and shows the message.
 */

/**
 * `revision` is the hotfix number: `0.9.10.1` and `0.9.10+1` are the same release (revision 1), and
 * `0.9.10` is revision 0. `pre` is the prerelease tag (`rc1` of `0.9.11-rc1`), null for a release.
 */
export type Version = { major: number; minor: number; patch: number; revision: number; pre: string | null };

/** What this extension build knows about the protocol; bumped with the extension's own release. */
export interface ProtocolRange {
  /** The version of this extension (the release it ships in). */
  own: string;
  /** The oldest `ragon` whose protocol this build speaks (inclusive). */
  oldest: string;
  /** The first `ragon` known to break the protocol (exclusive), or null while none is known. */
  firstBreaking: string | null;
}

export const PROTOCOL: ProtocolRange = { own: "0.9.10", oldest: "0.9.10", firstBreaking: null };

export type Compat =
  | { level: "ok"; message: null }
  | { level: "warn"; message: string }
  | { level: "refuse"; message: string };

const VERSION = /(?<![\d.])(\d+)\.(\d+)\.(\d+)(?:\.(\d+)|\+(\d+))?(?:-([0-9A-Za-z][0-9A-Za-z.-]*))?/;

/** Reads the first version in a string such as `ragon 0.9.11`, `ragon/0.9.11 (linux)`, `0.9.11.1`, `0.9.11+1` or `v0.9.11-rc1`. */
export function parseVersion(text: string | null | undefined): Version | null {
  const match = VERSION.exec(text ?? "");
  if (!match) return null;
  return {
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
    revision: Number(match[4] ?? match[5] ?? 0),
    pre: match[6] ?? null,
  };
}

/** Orders by release, then hotfix revision; a prerelease sorts before its release and prereleases by their tag. */
export function compareVersions(a: Version, b: Version): number {
  const release = a.major - b.major || a.minor - b.minor || a.patch - b.patch || a.revision - b.revision;
  if (release) return release;
  if (a.pre === b.pre) return 0;
  if (a.pre === null) return 1;
  if (b.pre === null) return -1;
  return a.pre < b.pre ? -1 : 1;
}

const show = (v: Version): string =>
  `${v.major}.${v.minor}.${v.patch}${v.revision ? `.${v.revision}` : ""}${v.pre === null ? "" : `-${v.pre}`}`;

export const MESSAGES = {
  unreadable: (text: string) =>
    `Ragon could not read the version of the installed ragon (${JSON.stringify(text.slice(0, 40))}), so the extension will not start; update ragon and the extension to the same release.`,
  tooOld: (found: string, need: string) =>
    `The installed ragon ${found} is older than the protocol this extension speaks (${need} or newer), so the extension will not start; update ragon.`,
  tooNew: (found: string, own: string) =>
    `The installed ragon ${found} changed the protocol this extension ${own} speaks, so the extension will not start; update the extension.`,
  differs: (found: string, own: string) =>
    `The installed ragon is ${found} and this extension is ${own}; they still speak the same protocol, so Ragon keeps working, but update both to the same release.`,
} as const;

/** Judges the installed `ragon` (the text of its version) against what this extension speaks. */
export function checkCompat(ragonVersion: string | null | undefined, range: ProtocolRange = PROTOCOL): Compat {
  const found = parseVersion(ragonVersion);
  const own = parseVersion(range.own);
  const oldest = parseVersion(range.oldest);
  if (!own || !oldest) throw new Error("the extension's own protocol range is not a version");
  if (!found) return { level: "refuse", message: MESSAGES.unreadable(ragonVersion ?? "") };
  if (compareVersions(found, oldest) < 0) return { level: "refuse", message: MESSAGES.tooOld(show(found), show(oldest)) };
  const breaking = parseVersion(range.firstBreaking);
  // A prerelease of a breaking release is judged as the release itself (safer).
  // A new major version breaks the protocol even when no breaking version is listed (safer default).
  if ((breaking && compareVersions({ ...found, pre: null }, { ...breaking, pre: null }) >= 0) || found.major > own.major) {
    return { level: "refuse", message: MESSAGES.tooNew(show(found), show(own)) };
  }
  if (compareVersions(found, own) === 0) return { level: "ok", message: null };
  return { level: "warn", message: MESSAGES.differs(show(found), show(own)) };
}
