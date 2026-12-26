/**
 * Every form of a Windows path, and the file it names by the folder of its thread: null where a request
 * with it takes no approval. The verdicts are written out, not computed; the server reads the forms the
 * same way (`PathUri::join` of its utils/path-uri). Read by answers.test.ts and extension.test.ts.
 */

/** The folders a thread can have: none that is known, two drives, and a share. */
export const FOLDERS = { none: null, "drive C": "C:\\work", "drive D": "D:\\work", share: "\\\\files\\team\\work" } as const;
export type Folder = keyof typeof FOLDERS;

const nowhere = { none: null, "drive C": null, "drive D": null, share: null };
/** What names the same file whatever the folder. */
const always = (file: string) => ({ none: file, "drive C": file, "drive D": file, share: file });

export const WINDOWS_PATHS: [name: string, path: string, names: Record<Folder, string | null>][] = [
  ["empty", "", nowhere],
  ["a zero character", "C:\\work\\a\0.txt", nowhere],
  ["relative", "src\\a.txt", { none: null, "drive C": "C:\\work\\src\\a.txt", "drive D": "D:\\work\\src\\a.txt", share: "\\\\files\\team\\work\\src\\a.txt" }],
  ["relative, forward slashes", "src/a.txt", { none: null, "drive C": "C:\\work\\src\\a.txt", "drive D": "D:\\work\\src\\a.txt", share: "\\\\files\\team\\work\\src\\a.txt" }],
  ["relative, out of the folder", "..\\a.txt", { none: null, "drive C": "C:\\a.txt", "drive D": "D:\\a.txt", share: "\\\\files\\team\\a.txt" }],
  ["relative, above the root", "..\\..\\..\\a.txt", { none: null, "drive C": "C:\\a.txt", "drive D": "D:\\a.txt", share: "\\\\files\\team\\a.txt" }],
  ["drive-relative", "C:a.txt", { none: null, "drive C": "C:\\work\\a.txt", "drive D": null, share: null }],
  ["drive-relative, small letter", "c:src/a.txt", { none: null, "drive C": "c:\\work\\src\\a.txt", "drive D": null, share: null }],
  ["drive-relative, another drive", "E:a.txt", nowhere],
  ["a drive alone", "C:", nowhere],
  ["rooted without a drive", "\\src\\a.txt", { none: null, "drive C": "C:\\src\\a.txt", "drive D": "D:\\src\\a.txt", share: "\\\\files\\team\\src\\a.txt" }],
  ["rooted without a drive, forward slashes", "/src/a.txt", { none: null, "drive C": "C:\\src\\a.txt", "drive D": "D:\\src\\a.txt", share: "\\\\files\\team\\src\\a.txt" }],
  ["drive-qualified", "C:\\src\\a.txt", always("C:\\src\\a.txt")],
  ["drive-qualified, forward slashes", "C:/src/a.txt", always("C:\\src\\a.txt")],
  ["drive-qualified, small letter", "c:\\src\\a.txt", always("c:\\src\\a.txt")],
  ["drive-qualified, with steps", "C:\\src\\.\\b\\..\\a.txt", always("C:\\src\\a.txt")],
  ["UNC", "\\\\other\\share\\a.txt", always("\\\\other\\share\\a.txt")],
  ["UNC, forward slashes", "//other/share/a.txt", always("\\\\other\\share\\a.txt")],
  ["WebDAV over TLS", "\\\\files.example.com@SSL\\DavWWWRoot\\src\\a.txt", always("\\\\files.example.com@SSL\\DavWWWRoot\\src\\a.txt")],
  ["WebDAV over TLS with a port, forward slashes", "//files@SSL@8443/team/a.txt", always("\\\\files@SSL@8443\\team\\a.txt")],
  ["WebDAV with a port", "\\\\files@8080\\team\\a.txt", always("\\\\files@8080\\team\\a.txt")],
  ["WebDAV, a folder with signs no share has", "\\\\files@SSL\\a+b=c;d,e[1]\\a.txt", always("\\\\files@SSL\\a+b=c;d,e[1]\\a.txt")],
  ["WebDAV, a folder longer than a share", `\\\\files@8080\\${"x".repeat(81)}\\a.txt`, always(`\\\\files@8080\\${"x".repeat(81)}\\a.txt`)],
  ["WebDAV, a folder with a sign no name has", "\\\\files@SSL\\te*am\\a.txt", nowhere],
  ["WebDAV, a folder with a point at the end", "\\\\files@SSL\\team.\\a.txt", nowhere],
  ["WebDAV without a folder", "\\\\files@SSL", nowhere],
  ["UNC without a share", "\\\\other", nowhere],
  ["UNC with an empty share", "\\\\other\\\\a.txt", nowhere],
  ["UNC with a step for its share", "\\\\other\\..\\a.txt", nowhere],
  ["three separators", "\\\\\\other\\share\\a.txt", nowhere],
  ["a device path to a drive", "\\\\?\\C:\\src\\a.txt", nowhere],
  ["a device path to a drive, forward slashes", "//?/C:/src/a.txt", nowhere],
  ["a device path to a share", "\\\\?\\UNC\\other\\share\\a.txt", nowhere],
  ["a device path to a volume", "\\\\?\\GLOBALROOT\\Device\\HarddiskVolume1\\a.txt", nowhere],
  ["a device", "\\\\.\\PhysicalDrive0", nowhere],
  ["a device path with a dot, to a drive", "\\\\.\\C:\\src\\a.txt", nowhere],
  ["a device path of the system", "\\??\\C:\\src\\a.txt", nowhere],
  ["the name of a device", "C:\\src\\NUL", nowhere],
  ["the name of a device, with an ending", "src\\con.txt", nowhere],
  ["a stream of a file", "C:\\src\\a.txt:more", nowhere],
  ["a stream of a file in the folder", "a.txt::$DATA", nowhere],
  ["a point at the end", "C:\\src\\a.txt.", nowhere],
  ["a space at the end", "src\\a.txt ", nowhere],
];

/** Folders that do not say where they are themselves: a path that needs one names nothing. */
export const UNCLEAR_FOLDERS = ["", "work", "C:work", "C:", "\\work", "/work", "\\\\files", "\\\\?\\C:\\work", "\\\\.\\C:\\work", "\\??\\C:\\work"];

/**
 * The other half of the forms is made from the grammar of a Windows path, `C:\folder\file` or `\\server\share\folder\file`:
 * each of its parts in turn gets every name that part can have, and every one it cannot. The names are written out here,
 * so a path is good because each part of it is, and bad because of the one part that is not.
 */
export type Part = "server" | "share" | "folder" | "file";
export const PARTS: Part[] = ["server", "share", "folder", "file"];

/** What a folder has instead of a file of that name. A server or a share is none of them. */
const DEVICES = ["con", "PRN", "aux", "Nul", "COM1", "com9", "com\u00b9", "com\u00b2", "com\u00b3", "LPT1", "lpt9", "lpt\u00b9", "lpt\u00b2", "lpt\u00b3", "CONIN$", "conout$"];
/** What follows a server that is reached as a web folder (WebDAV): `[@SSL][@port]`. */
const WEB = ["@SSL", "@ssl", "@SSL@443", "@SSL@8443", "@80", "@8080", "@1", "@65535"];
/** Names that every part can have. */
const PLAIN = ["a", "team-1", "team_1", "x.y.z", "com10", "console", "nul1", "auxiliary", "com0", "LPT0.txt", "clock$", "b\u00fcro", "\u6587\u66f8", "x".repeat(80)];
/** Names a folder or a file can have: also with a space inside or in front, a point in front, and signs a share cannot have. */
const LOCAL = [...PLAIN, ".env", " a", "a b.txt", "a[1]+b=c;d,e.txt", "a'b&c%d@e#f!g~1$", "con-a.txt", "a.nul", "\u{1f600}", "x".repeat(255)];
export const GOOD_NAMES: Record<Part, string[]> = {
  server: [
    ...PLAIN, ...DEVICES, "con.example.com", "localhost", "files.example.com", "files.example.com.", "a.", "a.txt.",
    "192.0.2.7", "2001-db8--1.ipv6-literal.net", "fe80--1s4.ipv6-literal.net", "wsl$", "wsl.localhost",
    ...["files", "files.example.com", "files.example.com.", "192.0.2.7", "2001-db8--1.ipv6-literal.net", "b\u00fcro"].flatMap((host) => WEB.map((web) => `${host}${web}`)),
    // Every sign the documentation of computer names leaves open.
    ...[..."!#$%&'()+-;=@[]^_`{}~ "].map((sign) => `aa${sign}bb`),
    // An `@` is one of them where no web folder can be meant.
    "@aa", "@aa@bb", "aa@bb@SSL", "aa@bb@8443", "files@TLS", "files@SSLx", "files@SSL443", "files@44x", "files@http", "files@bb.example.com",
  ],
  share: [...PLAIN, ...DEVICES, "C$", "print$", "Ubuntu-24.04", "my files", "a&b", "pipes", "a pipe"],
  folder: LOCAL,
  file: LOCAL,
};

/** One sign at the front, inside, and at the end. */
const around = (signs: string[]) => signs.flatMap((sign) => [`${sign}aa`, `aa${sign}bb`, `aa${sign}`]);
/** Names that no part can have, by what is wrong with them. */
const NEVER = {
  "a sign no name has": around(["<", ">", ":", '"', "|", "?", "*"]),
  "a control character": around(["\0", "\x01", "\t", "\n", "\x1f"]),
  "half a character": around(["\ud83d", "\ude00"]),
  "a space, or more than a point, at the end": ["a ", "a.txt ", "a..", "a .", "...", " ", ". ", ".. "],
  "a stream": ["a.txt:more", "a.txt::$DATA", "a::$INDEX_ALLOCATION"],
  "too long": ["x".repeat(256)],
};
const POINT = { "a point at the end": ["a.", "a.txt."] };
/** Names that no folder and no file can have. */
const NEVER_LOCAL = {
  ...NEVER, ...POINT,
  "a device": DEVICES,
  "a device with an ending": DEVICES.flatMap((name) => [`${name}.txt`, `${name}.tar.gz`, `${name} .txt`, `${name}  .x`]),
};
const BAD: Record<Part, Record<string, string[]>> = {
  server: { ...NEVER, 
    "a sign no server has": around([","]),
    "a point too many": [".a", "a..b", "..a", "a..@SSL", ".a@SSL"],
    // `@SSL`, `@` with a number and `@` with nothing begin a web folder, which then must be whole: a host, `@SSL`, a port, in that order.
    "no whole web folder": [
      "@", "@SSL", "@SSL@443", "@8080", "files@", "files@@", "files@@SSL", "files@SSL@", "files@SSL@@443", "files@SSL@SSL", "files@443@SSL", "files@SSL@443@443",
      "files@SSL@x", "files@SSL@44x", "files@SSL@ 443", "files@443@x", "files@SSL ", "files@443 ", "files@SSL.", "files@443.", "files @SSL",
    ],
    "a number that is no port": ["files@0", "files@SSL@0", "files@65536", "files@SSL@65536", "files@999999", "files@SSL@-1", "files@SSL@1.5"],
    "a port behind a colon": ["files:8080", "[2001:db8::1]", "2001:db8::1"],
    "a step": [".", ".."], "nothing": [""],
  },
  share: { ...NEVER, ...POINT, "a sign no share has": around(["[", "]", "+", "=", ";", ","]), "what is no share of files": ["pipe", "PIPE", "mailslot", "IPC$"], "a step": [".", ".."], "too long for a share": ["x".repeat(81)], "nothing": [""] },
  folder: NEVER_LOCAL,
  file: NEVER_LOCAL,
};
const each = (part: Part) => Object.entries(BAD[part]).flatMap(([fault, names]) => names.map((name): [fault: string, name: string] => [fault, name]));
export const BAD_NAMES = { server: each("server"), share: each("share"), folder: each("folder"), file: each("file") };

/** The paths that say themselves where they start, with `name` in one part. */
export function startingPaths(part: Part, name: string): string[] {
  switch (part) {
    case "server": return [`\\\\${name}\\team\\a.txt`, `//${name}/team/src/a.txt`, `\\\\${name}\\team`, `\\/${name}/team\\..\\a.txt`];
    case "share": return [`\\\\files\\${name}\\a.txt`, `//files/${name}/src/a.txt`, `\\\\files\\${name}`, `\\\\files\\${name}\\`, `\\\\files\\${name}\\..\\a.txt`];
    case "folder": return ["C:\\", "C:/", "\\\\files\\team\\", "//files/team/"].flatMap((root) => [`${root}${name}\\a.txt`, `${root}src/${name}/a.txt`, `${root}${name}\\..\\a.txt`]);
    // More than one separator is one, except in front of a server and of a share.
    case "file": return [`C:\\${name}`, `C:/src/${name}`, `\\\\files\\team\\${name}`, `//files/team/src/${name}`, `C:\\\\src//${name}`, `\\\\files\\team\\\\${name}`];
  }
}
/** The paths that take their start from a folder on drive C, with `name` in one part. */
export function leaningPaths(part: Part, name: string): string[] {
  switch (part) {
    case "folder": return ["", ".\\", "..\\", "\\", "/", "C:"].flatMap((start) => [`${start}${name}\\a.txt`, `${start}${name}/../a.txt`]);
    case "file": return ["", "./", "src\\", "\\", "/src/", "C:", "c:src/"].map((start) => `${start}${name}`);
    default: return [];
  }
}
/** The folders a thread can be said to have, with `name` in one part. */
export function threadFolders(part: Part, name: string): string[] {
  switch (part) {
    case "server": return [`\\\\${name}\\team\\work`, `//${name}/team`];
    case "share": return [`\\\\files\\${name}\\work`, `//files/${name}`, `\\\\files\\${name}\\..\\work`];
    case "folder": return [`C:\\${name}\\work`, `C:\\${name}\\..\\work`, `\\\\files\\team\\${name}\\work`];
    case "file": return [`C:\\${name}`, `//files/team/${name}`];
  }
}
/** Paths that need the folder of the thread, one for each way to need it that does not name a drive. */
export const LEANING = ["a.txt", "src/a.txt", "..\\a.txt", "\\src\\a.txt", "/a.txt"];

/** What stands for the letter of a drive and is none: the last two only look like `s` and `k` to a test that ignores case. */
export const BAD_DRIVES = ["1:\\a.txt", "CC:\\a.txt", ":\\a.txt", " C:\\a.txt", "\u00c4:\\a.txt", "\u017f:\\a.txt", "\u212a:\\a.txt"];
