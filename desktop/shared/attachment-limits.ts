// Desktop renderer and main process limits, matching the web upload caps.
export const IMAGE_CAP = 20 * 1024 * 1024;
export const FILE_CAP = 100 * 1024 * 1024;

export function checkAttachmentSize(size: number, kind: "image" | "file"): void {
  const cap = kind === "image" ? IMAGE_CAP : FILE_CAP;
  if (size > cap) throw new Error(`The limit is ${cap >> 20} MB.`);
}
