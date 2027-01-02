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
3. The index holds `docs/` (not `docs/dev/`, not release notes) and the English front, companies and privacy
   pages **as the website builder renders them**, cut into passages at their own headings; a long section is cut
   between paragraphs. A table row keeps its column names, the paragraph above its own table, and the footnote
   its mark points to, also when the next table follows it directly; a table with other text below it stays whole up to 3000 characters. Slogans, comparisons
   with other products and the examples of an option (`e.g.` in a table of options) are left out. A passage
   with an unfilled `[[...]]` stops the service at start.
4. **What a visitor reads is passages of the pages, word for word, under their titles.** The model chooses them
   by number. It is offered every passage on prices, privacy and hardware (`CORE_DOCS` and the site's pages in
   `retrieval.py`; they stand first, so the model server reads them once) and the 16 the search finds. It names
   up to six likely ones, then up to three of those that answer, or `NONE`, and is then asked about each one
   alone, under its number. The passage is shown only when that reply is, as a whole, one of the written forms of
   yes with the same number (`YES` in `service.py`: `yes [2]` or `yes 2`, with a capital letter or a full stop). Every other
   reply counts as not known; there is no list of the ways to be unsure. The two rules below apply in code, whatever the model
   says. **Nothing it writes is shown**, on any subject: the
   service holds no text of the model that could be cut, wrong or in the wrong language. Sentences of the pages
   that say more than is true, or read as if they did, are listed with their tracker issues (`BLANKET`), and the
   passages that hold them are left out; a test fails when a page is put right and its line can go.
5. A question that is not English is translated by the model to search and to choose with; the translation is
   not shown. The visitor gets the passage from the page in their language. Where the site has none, the
   English passage is shown with a line that says so (`languages.py`). The same goes for a section whose
   translation states another figure than the English page: `figures.py` reads each price as a value, in the
   language's own way of writing numbers, with its currency, its plan, its period (month or year) and whether it
   is the lowest price, and compares paragraph by paragraph. It reads a price only in the phrases the pages use
   (`PRICES`). A sign, a unit or another word at a price makes it unread, and the English text is shown. So a new
   language, or new words around a price on the companies page, need their line there; the tests say which one is
   missing. Every other figure is compared with its sign, its unit and its lower bound, which may be a plus sign or
   the language's words for "or later" (`OR_MORE`). Two figures of one kind must stand in the same order, with the same
   names beside them; where a language turns two counts around, the words for what they count are in `COUNTED`. Words
   that are in neither table send the visitor to the English text.
   The products are compared line by line: a cell of a table and each bar in it are lines of their own, so a figure keeps
   the product of its row and of its bar. In a line with several measurements, a product that directly labels an
   English figure must stay with that figure. The name can move to the other side when the association stays clear.
   If the translated label is unclear, the assistant uses the English text. The pages supply the product names, including
   bar labels and names in the first cell of a measured row that translations leave unchanged. A new machine or engine
   in a table needs no line there.
6. `NONE` becomes the panel's "don't know, ask here" line with links to the likely pages. A reply the model did
   not finish (`finish_reason` other than `stop`) is dropped. One time limit (60 seconds) covers all calls; a
   `wait` event before each call, which the panel ignores, keeps it from giving up.
7. Source links come from the index, never from the model's text.

### Passages that belong together

Some passages are true and still mislead alone: "nothing for the program" without the support plans, the plans
without the free software, "nothing leaves the machine" without what the air gap does not cover. `BELONGS` in
`retrieval.py` names the subjects (money, the air gap, 32 GB, company sign-in, what stays on the machine, users
without a number or a fee) and for each the passage with the other half, by its address and the words it must have: the
plans' passage has both what is free and the paid plans. Whatever the model picks, a passage on one of these subjects is shown **with** that passage, and the
check reads the two together. The rule looks for the subject, not for known sentences, so it holds for a page
that is written later. If a heading changes and a companion is no longer found, or only half of it, the service does not start and
says in one line which passage is missing at which address.
It adds a passage too often rather than too seldom.

### Passages that hold for one machine only

A passage whose page or heading names one machine, way in or app (`SCOPES`: Mac, Windows, AMD, a messenger,
remote access, this website and so on) is offered only when the question names it too. Otherwise the general passages answer.
A heading that names three or more counts as general. In a heading "windows" with a small letter are those on a screen.
`MEANT` has other words by which a question names one of them (Metal, WSL2, Tailscale); they limit no passage.

**When you change a page:** a new subject with two halves needs a line in `BELONGS`, a new machine or app one in
`SCOPES`, and in `MEANT` the other words visitors use for it. The index is built once, at start, so restart the service after the pages change.

### What is left

A shown passage can still miss the question: the model may choose the wrong one. The visitor then reads a true
sentence of the site under its title, not a false one. A mistake on a page is shown as it stands on the page.

Kept: counters (printed when the service stops). Not kept: questions, audio, answers, addresses (a salted
hash lives in memory for the limits). A visitor who leaves an e-mail has it appended, with the conversation,
to the leads file (mode 0600, at most 5 MiB).

## Threat model

| Threat | What stands against it | What is left |
| --- | --- | --- |
| Prompt injection | No tools, commands, accounts or memory; the only untrusted input is the visitor's own question; the panel writes text with `textContent` | A visitor can make the model choose a passage that does not fit, or say "don't know". No text of theirs or of the model comes back |
| Use as a free model | Nothing but passages of the pages comes back; caps on every reply, limits, no history | Any question costs up to six short calls. The limits bound the cost |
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

Every page has a size budget of 305 KB with the files it loads (`SIZE_BUDGET_BYTES` in
`website/src/website_builder.py`). The panel adds about 1.5 KB to each page before the first click, and the
largest page, the Telugu front page, has less than 1 KB to spare with it; the panel itself is fetched on the
first click and does not count. A build that no longer fits fails and says so, and
`tests/test_site_assistant.py` builds all languages with the panel against the same limit.

## To switch on (none of it is done)

1. Choose and dedicate one node (the panel says "DGX Spark"); no nights, lanes or other users on it.
2. Put it on the isolated segment; check from it that nothing else on the home network answers.
3. Run the model server, the speech sidecar and this service as a system user of their own, started at boot.
   Check that the model server logs no prompts.
4. Add a DNS name for the service, its certificate, and the TLS proxy on the node.
5. On the relay box: the forward rule and the restricted tunnel account.
6. Start the service with `--origin https://ragon.dreamference.ai --public-name <the new name> --trust-forwarded`.
7. Deliver the leads file to the enterprise mailbox (**not built**) and set how long leads are kept.
8. Have the privacy text approved and the translations checked, with the lines in `languages.py`.
9. Read a batch of real test answers and accept the risk of passages that miss the question.
10. Set `WEBSITE_ASSISTANT=1` and `WEBSITE_ASSISTANT_URL=https://<the new name>/assist` in the site build.

To switch off: unset the two variables and rebuild, or stop the service (the panel then shows the fallback).
