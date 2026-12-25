// The Backups page's English texts: their literal strings, their message helpers, and a rendered state.
import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { afterEach, beforeAll, describe, expect, it } from "vitest";
import { backupsText } from "./english";
import { loadAdminLocale, setAdminLocale } from "../../../i18n";

beforeAll(async () => { await loadAdminLocale("ar"); });
afterEach(() => setAdminLocale("en"));

describe("backups english source", () => {
  it("holds the literal strings the page shows", () => {
    const text = backupsText;
    expect(text.title).toBe("Backups");
    expect(text.scheduleHeading).toBe("Destination and schedule");
    expect(text.loading).toBe("Reading the backup state.");
    expect(text.unreadable).toBe("The backup state could not be read.");
    expect(text.unavailable).toBe("This node offers no backups.");
    expect(text.noDestination).toBe("No destination is set yet.");
    expect(text.choose).toBe("Choose a destination");
    expect(text.keyNote).toContain("never the passphrase");
    expect(text.mismatch).toBe("The two passphrases differ.");
    expect(text.short).toBe("The passphrase must be at least 8 characters.");
    expect(text.noKey).toBe("No backup key yet.");
    expect(text.every.day).toBe("Every day");
    expect(text.every.week).toBe("Every week");
    expect(text.scheduleZone).toBe("UTC");
    expect(text.noNext).toBe("No schedule is set.");
    expect(text.noLast).toBe("No backup has run yet.");
    expect(text.lastOk).toBe("Succeeded");
    expect(text.lastFailed).toBe("Failed");
    expect(text.backUpNow).toBe("Back up now");
    expect(text.backUpNode).toBe("Back up this node");
    expect(text.backUpTitle).toBe("Back up");
    expect(text.restoreSource).toBe("From");
    expect(text.restoreTarget).toBe("Into");
    expect(text.needsPassphrase).toBe("needs passphrase");
    expect(text.verified).toBe("verified");
    expect(text.unverified).toBe("unverified");
    expect(text.unverifiedNote).toContain("authenticated before restore applies anything");
    expect(text.passphraseNeeded).toContain("unverified backup");
    expect(text.restoreButton).toBe("Restore…");
    expect(text.restoreNone).toBe("There is no backup in the destination.");
    expect(text.failed).toBe("The action could not be completed.");
  });

  it("fills every message helper with its values", () => {
    expect(backupsText.fingerprint("abcd1234")).toBe("Key abcd1234");
    expect(backupsText.next("2026-12-19 02:30 UTC")).toBe("Next run: 2026-12-19 02:30 UTC");
    expect(backupsText.destinationEffect("volume-a", "primary")).toBe(
      "primary will write its backups to volume-a, encrypted with a key from the passphrase you typed.");
    expect(backupsText.backUpAll(3)).toBe("Back up all 3 nodes");
    expect(backupsText.backUpNodeNote("primary")).toBe("Copies the accounts and settings of primary to its destination now.");
    expect(backupsText.fleetNote(4)).toBe(
      "Starts a backup on each of the 4 nodes, each to its own destination. Use it only when every node should be backed up now.");
    expect(backupsText.restoreConsequence("primary")).toBe(
      "Replaces the accounts and settings on primary with those in the chosen backup. Changes made on primary since that backup are lost.");
    expect(backupsText.restoreFiles(7)).toBe("Backup files (7)");
    expect(backupsText.restoreEffect("ragon-backup-20261218T023000Z.bak", "primary")).toBe(
      "primary will replace its accounts and settings with those in ragon-backup-20261218T023000Z.bak.");
  });

  it("answers in the current language", () => {
    expect(backupsText.title).toBe("Backups");
    setAdminLocale("ar");
    expect(backupsText.title).not.toBe("Backups");
    expect(backupsText.next("02:30")).not.toContain("Next run");
  });

  it("names the page's regions on a rendered page", () => {
    const html = render(h("section", { className: "admin-backups", "aria-label": backupsText.title },
      h("h2", null, backupsText.scheduleHeading),
      h("p", null, `${backupsText.destination}: ${backupsText.noDestination}`),
      h("p", null, backupsText.keyNote),
      h("p", null, `${backupsText.every.day} · 02:30 ${backupsText.scheduleZone} · ${backupsText.next("2026-12-19 02:30 UTC")}`),
      h("h3", null, backupsText.last),
      h("p", null, `${backupsText.lastOk}: clean (2026-12-18 02:30 UTC)`),
      h("p", null, `${backupsText.lastFailed}: disk full`),
      h("h3", null, backupsText.backUpTitle),
      h("button", null, backupsText.backUpNow),
      h("button", null, backupsText.backUpNode),
      h("button", null, backupsText.backUpAll(2)),
      h("p", null, backupsText.running),
      h("h3", null, backupsText.restore),
      h("p", null, `${backupsText.restoreSource} ${backupsText.restoreTarget}`),
      h("p", null, `${backupsText.restoreChoose} / ${backupsText.restoreChooseUtc}`),
      h("p", null, `${backupsText.verified} ${backupsText.unverified} ${backupsText.needsPassphrase}`),
      h("p", null, backupsText.restoreButton),
      h("p", null, backupsText.unverifiedNote),
      h("p", null, `${backupsText.passphrase} ${backupsText.again} ${backupsText.restorePassphrase}`),
      h("p", null, backupsText.restoreConsequence("primary")),
      h("p", null, `${backupsText.passphraseNeeded} ${backupsText.mismatch} ${backupsText.short}`),
      h("p", null, `${backupsText.setDestination} ${backupsText.setSchedule}`),
      h("p", null, `${backupsText.noNext} ${backupsText.noLast} ${backupsText.noKey} ${backupsText.failed}`),
      h("p", null, `${backupsText.fleetTitle} ${backupsText.fleetNote(2)}`),
      h("details", null, h("summary", null, backupsText.restoreFiles(7)))));
    const visible = html.replace(/<[^>]+>/g, " ");
    for (const phrase of ["Destination and schedule", "No destination is set yet.", "Every day", "Next run: 2026-12-19 02:30 UTC",
      "Succeeded: clean", "Failed: disk full", "Back up all 2 nodes", "Backup files (7)",
      "Restore…", "unverified", "The two passphrases differ.", "No backup has run yet.",
      "Replaces the accounts and settings on primary with those in the chosen backup"]) expect(visible, phrase).toContain(phrase);
    expect(backupsText.title).toBe("Backups");
  });
});
