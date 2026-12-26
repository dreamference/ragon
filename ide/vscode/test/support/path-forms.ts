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
