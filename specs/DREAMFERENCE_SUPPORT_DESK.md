# Private support desk

## 1. Private support requests and first-reply clock

**0.9.13 requirement (#2854).** The public offer and terms remain the source of
truth for eligibility (README.md, “Ragon for companies”, lines 363–379, and
#2261/#2271). Today the site publishes the contact route
(`website/src/website_builder.py:120`) and the assistant panel can keep a
contact and up to six turns in a local spool
(`scripts/site_assistant/service.py:48–49,324–342,593–620`). This spool does
not deliver mail or create issues (`docs/dev/site-assistant.md:124`).

### Intake and replies

| Input | Processing | What the sender sees |
| --- | --- | --- |
| New message at the existing support mailbox | A worker polls the existing mailbox over its authenticated mail interface. It checks the sender against the existing customer records, records the verified plan and the severity stated by the customer, and creates one issue in a new private support repository. A later message on a known request appends to that issue. | Staff reply from the issue via the existing mailbox. |
| Explicit contact from the site assistant | The panel gives the existing spool a stable submission ID and stores the address and the bounded transcript the visitor chose to send. The same worker creates one issue per submission. An unverified contact enters private triage. | The panel confirms once the contact is durably queued. Panel intake sends no automatic email. |

Use the existing mail account, private repository hosting and a scheduled
worker. No new vendor or paid service is required. Poll every five minutes by
default. Keep the mailbox cursor, spool, issue mapping and delivery state on
the service machine with access limited to its service account. Store the
reply address, request text, customer and plan, original severity, receipt
and due times, and staff replies in the private issue. Use a generic issue
title. Treat customer text as inert plain text. Keep attachments in the
mailbox for authorised staff to inspect. The panel retains its existing input
and spool bounds. The shipped worker requires a private target and stops
intake if the repository cannot be verified as private. Operational logs
contain counts and error classes only. The public site and the product
tracker receive no request text, contact details or issue references.

Use a mailbox delivery identity and the panel submission ID as deduplication
keys. A worker restart after issue creation must reconcile by that identity
before trying again. An unavailable mailbox, repository or full spool raises
a private operator alert. Accepted items stay queued and keep their original
receipt times. A panel submission that cannot be durably accepted receives a
retryable error. A staff-only reply action previews the body and sends to the
issue's recorded reply address. The worker records success only after the
mail server accepts the reply. A failed send leaves the clock open and shows
the failure. On an ambiguous send, reconcile against the sent mailbox or
ask staff to resolve it before retrying.

### First-reply clock

| Verified plan and stated severity | Business time to first staff reply |
| --- | --- |
| Business, any severity | 4 hours |
| Enterprise, serious | 1 hour |
| Enterprise, other or unspecified | 4 hours |
| Unverified plan | Private triage with no promise displayed until verified |

An Enterprise problem is serious when nobody can use the node: the model
does not answer, or people cannot sign in (owner, 2026-12-24 and
2026-12-25; the public terms in README.md say the same).

Count from original receipt, including delays in ingestion. Count only
Monday through Friday, 09:00 inclusive to 17:00 exclusive UTC, skipping the
union of the published Portugal and United States holiday calendars. Start
counting at the next opening for anything received outside that window. A
deadline can fall at 17:00. Plan or severity corrections recompute the due
time from the original receipt. Show the UTC due time, plan, severity and
waiting, replied or overdue state in the issue. Send one private reminder
30 business minutes before the due time while the first reply is outstanding.
If intake or clock recovery misses that point, notify staff on recovery
with the actual due time. A missing calendar is a clock error for private
triage. It must not produce an estimated promise.

### Tests to write first

1. Deliver a paid customer's email twice, including a restart after remote
   creation. Assert one issue with the verified plan, stated severity and
   original receipt. A threaded follow-up updates the same issue.
2. Submit and retry a panel contact. Assert one private issue, no outbound
   mail, and confirmation only after durable intake. Exercise a full spool.
3. Exercise both plan durations, a receipt at closing, a weekend, and
   holidays unique to each calendar. Assert exact UTC deadlines, one
   reminder across restart, and receipt-based recalculation after triage.
4. Send a staff reply, then simulate failure and ambiguous delivery. Assert
   only a confirmed send completes the first reply and retries do not
   silently send a duplicate. An unprivileged user cannot send a reply.
5. Reject a public or unverifiable target. Check with unique fixture text
   that no request content reaches logs, public pages or the product
   tracker, even on failure. Recover queued requests after an outage.

### Owner decisions still open

- Which existing mailbox access and holiday calendars should operations
  approve? Default to authenticated mailbox polling and a checked annual
  calendar for Portugal's national holidays and observed US federal
  holidays. Leave intake or the clock in private triage if its dependency
  cannot be configured.
- Who can reply and how long is a closed request retained? Default to
  designated support staff only, with the existing company support
  retention policy applied to both mailbox and issues. If no retention
  schedule is approved, keep deletion manual pending that decision.
