# Ragon 0.9.11 — release notes

This file holds the known issues only. The sentence on what a user gets and "What you get" are still to be
written, and so are the 20 language files in `docs/releases/0.9.11/`: land it together with them.

---

## Ragon 0.9.11

### Known issues

- **Use a node only on a home network where you trust every device.** On a Linux or Mac node, the web page's usual address starts with `http://`, so signing in and changing your password are not encrypted there. On a device that trusts the node's certificate, open the page with `https://` instead. A fix is planned for 0.9.12.
- **With several nodes, open the primary node's page yourself.** When a secondary node forwards your browser to the primary, another device on your network could answer in the primary's place and show a false sign-in page. Bookmark the primary's own `https://` address and use that. A fix is planned for 0.9.12.
- **A model server on another machine can receive its key unencrypted.** If Ragon reaches it over `http://`, image search and Night Shift send the key in readable form. Keep the model server on the same computer, or use this only on a home network you trust. A fix is planned for 0.9.12.
- **Signal needs a node with accounts.** On a node without accounts, Signal cannot be set up; turn accounts on first. A fix is planned for 0.9.12.
- **A Mac node needs an Apple M3 chip or later.** It does not start on M1 or M2. Support for M2 is planned for 0.9.12.
- **Ask only advises in 0.9.11.** It explains and links to the page where you make a change, and it can be wrong. In the safety and quality check in the browser it passed 44 of 45 required questions; the other one failed because of the test setup, and no unsafe action was seen.

---

Release checklist: not written yet.
