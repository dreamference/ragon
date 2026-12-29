import { localized, msg } from "../../../../i18n";
/** Every user-facing string of the primary's certificate card. */
export const authorityText = localized({
  title: "Certificate of the primary",
  identity: "Fingerprint of this cluster",
  compare: "A computer that signs in here for the first time shows this fingerprint. Compare the two.",
  intro: "Other tools trust the primary after they are given its certificate.",
  fingerprint: "CA SHA-256",
  download: "Download the certificate",
  run: (file: string) => msg("Save {file}, then run the line for your tool in the folder it is in.", { file }),
  replace: (word: string) => msg("The primary did not report its network name. Replace {word} with it before you run a line.", { word }),
  python: "After a Python line, that shell trusts only this certificate.",
  copyLine: (tool: string) => msg("Copy the line for {tool}", { tool }),
  copy: "Copy",
  copied: (tool: string) => msg("{tool} line copied to clipboard.", { tool }),
  loading: "Reading the certificate…",
  none: "The primary has no certificate yet.",
  failed: "The certificate could not be read.",
  retry: "Try again",
});
