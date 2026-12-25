# The site assistant ("Ask Ragon")

A panel on the product site that answers questions about Ragon from the public pages, running on a node that
Dreamference runs. Tracker #2516. **State: built and tried locally; not live.** The site is built without it unless
`WEBSITE_ASSISTANT=1`, and the service binds `127.0.0.1` only, with no option to bind anything else.

## Parts

| Part | Where |
| --- | --- |
| Panel (button; dialog, styles and script fetched on the first click) | `website/src/next/assist/`, strings in `website/i18n/next/assist/` |
| Build switch, service address | `WEBSITE_ASSISTANT=1`, `WEBSITE_ASSISTANT_URL` (default `/assist`) in `website_builder.py` |
| Answering service (Python standard library) | `scripts/site_assistant/` |
| Tests | `tests/test_site_assistant.py` |

Preview: build into a copy of `website/`, then
`python scripts/site_assistant/service.py --leads-file /tmp/leads.jsonl --preview-site <the copy>`.
It needs a model server on port 8000 and, for the microphone, the speech sidecar on port 8100.

## How a question is answered

1. Caps: question 500 characters, body 24 KiB, audio 1 MiB (the panel records at most 30 s).
2. Limits, in memory: 5 a minute and 40 a day per visitor, 30 a minute and 1000 a day for everybody
   (spoken input counts too). One answer runs, two wait up to 30 s, the next is told to try later.
3. A question that is not English is translated by the model for search, because the pages are English; the
   model itself is asked the visitor's original question and told to reply in that language (an English draft for
   a non-English question on a non-English page is re-asked once and withdrawn if still English).
4. The index holds `docs/` (not `docs/dev/`, not release notes) and the English front, companies and privacy
   pages **as the website builder renders them**, cut at their own sections and headings; sample sessions, buttons and
   navigation are left out. A passage with an unfilled `[[...]]` stops the service at start.
5. Fixed passages by subject (`TOPICS` in `retrieval.py`): prices, plans, reply times, lifecycle, trust and company matters get
   the companies page's plans, reply times, lifecycle, trust and procurement answers, first in what the model reads; hardware, speed/benchmarks, fit-check, privacy, sign-in and
   air-gap questions get the section that answers them; sign-in, password, lost-phone, system-requirements, client and website-cookie questions
   and questions about somebody leaving get the named documentation sections (`SECTIONS`), and who makes Ragon
   comes from the site's footer. A table row in these sections and in the block is given with each cell under its
   column's name.
   A block on what leaves the machine (`PRIVACY_BLOCK`: the table and air-gap section of the privacy
   reference, the remote-access text, the Mac page's egress-audit statement, and the context-fragment and unencrypted-messenger warnings) goes with every question that is not
   plainly about prices or hardware. It is read from `docs/` when the service starts; a section that is renamed
   stops the start. BM25 adds up to four more, or eight when there are no fixed passages. The model answers at
   temperature 0. Nothing found, no answer.
6. The model gets fixed rules, one block of pages (the fixed passages first) and the question. No tools, no history, an answer of at
   most 400 tokens. `NOANSWER` becomes the panel's "don't know, ask here" line.
7. The answer leaves in whole sentences. It is withdrawn (same line) when it holds a web address the passages
   do not spell the same way, an unfilled `[[...]]`, an amount they do not state (`amounts.py`: money, node
   counts, durations, any number from 100 on), a `ragon-admin` command no public text names, or when it is
   truncated at `max_tokens` or the character cap.
   A finished answer is also refused (`claims.py`) when it says that nothing is sent without its exceptions
   (true statements from `privacy.md` with adjacent-sentence feature exceptions or about repositories alone pass),
   claims the air gap blocks user-configured MCP servers or omits air-gap exclusions after saying only the model
   server is reached, claims nobody else sees connected mail or that the egress audit proves no connection ever
   leaves, or names the egress audit without Linux and Windows. Blanket "nothing is sent" claims are also refused
   when they open the answer or shut out their own exceptions ("to anyone", "not even"). The model is asked once
   more, then the visitor gets the "don't know" line.
   With the privacy block, or an answer that does not read as English whatever the page's language (the check
   then reads an English translation for both `amounts.py` and `claims.py`; refused, untranslated or non-English
   check replies withdraw the answer), the answer is held until it is checked. While it is held (including before
   question translation) the service sends `wait` events, which the panel ignores, so that it does not give up.
   One time limit (60 seconds) covers question translation, both asks and check translation; an answer cut off by
   it is withdrawn.
8. Source links come from the index (fixed subject pages first, deduplicated across anchors on the same page when
   other pages match), never from the model's text. A "don't know" after the model was asked (it said it is not
   sure, or the answer was withdrawn) carries them too, so the visitor gets the best page and no guess.

Kept: counters (printed when the service stops). Not kept: questions, audio, answers, addresses (a salted
hash lives in memory for the limits). A visitor who leaves an e-mail has it appended, with the conversation,
to the leads file (mode 0600, at most 5 MiB).

## Threat model

| Threat | What stands against it | What is left |
| --- | --- | --- |
| Prompt injection | No tools, commands, accounts or memory; the only untrusted input is the visitor's own question; the panel writes text with `textContent` | A visitor can make the model say something wrong or off-topic **to themselves**, and screenshot it. A wrong shell command without a web address is not detected |
| Use as a free model | Retrieval gate, refusal rule, an answer cap of 400 tokens, limits, no history | Both gates can be talked around: any question naming a Ragon topic reaches the model. The limits bound the cost, not the topic |
| Denial of service | Limits, queue of 1 + 2, 16 connections, 10 s socket timeout, a dedicated node | A slow sender can hold connections (the timeout is per read); many addresses (IPv6) can use up the global limit. The proxy in front needs its own request timeouts and rate limit. Failing is mild: the panel shows docs search and the address |
| Hostile audio | 1 MiB cap, rate limit | The speech server decodes untrusted media: the largest parser exposed. Keep its container without network and up to date |
| Cross-site calls, DNS rebinding | Allowed origins and Host names, JSON content type | Not authentication: a script can send any header |
| Forged leads | 3 a day per visitor, address shape check, control characters removed | The conversation is what the browser sends, so it can be invented. Treat the file as untrusted mail |
| Data on the node | No source code, no accounts, no keys to other machines | It holds the leads file, and, once public, the TLS key of its name and the tunnel key. All three are readable after a takeover |
| The node is taken over | Its place on the network (below) | It can lie to visitors and read leads until it is switched off |

### What the relay box would forward

One new name, one port (443), to one port on the assistant node, through a tunnel the node opens outward
(the way [remote access](remote-access.md) works); only paths under `/assist/`. The box must pass the
visitor's address on (PROXY protocol to a small TLS proxy on the node, which sets `X-Forwarded-For`; the
service then runs with `--trust-forwarded`), otherwise every visitor shares one limit. The tunnel key on the
box is restricted to that one listening port, with no shell. The box's proxy must not log addresses, or the
privacy text is untrue.

### The home network

No router port is opened. The node sits on its own network segment from which it can reach **only** the
relay box (and time and updates): no route to other machines, no mounted shares, no SSH keys, no overlay
membership, no fleet agent. A firewall on the router or switch enforces this, not the node itself.

The front page has a size budget of 280 KB. With the panel on, the Telugu page is under 1 KB below it; a build
that no longer fits fails and says so.

## To switch on (none of it is done)

1. Choose and dedicate one node (the panel says "DGX Spark"); no nights, lanes or other users on it.
2. Put it on the isolated segment; check from it that nothing else on the home network answers.
3. Run the model server, the speech sidecar and this service as a system user of their own, started at boot.
   Check that the model server logs no prompts.
4. Add a DNS name for the service, its certificate, and the TLS proxy on the node.
5. On the relay box: the forward rule and the restricted tunnel account.
6. Start the service with `--origin https://ragon.dreamference.ai --public-name <the new name> --trust-forwarded`.
7. Deliver the leads file to the enterprise mailbox (**not built**) and set how long leads are kept.
8. Have the privacy text approved and the translations checked.
9. Read a batch of real test answers and accept the risk of wrong ones.
10. Set `WEBSITE_ASSISTANT=1` and `WEBSITE_ASSISTANT_URL=https://<the new name>/assist` in the site build.

To switch off: unset the two variables and rebuild, or stop the service (the panel then shows the fallback).
