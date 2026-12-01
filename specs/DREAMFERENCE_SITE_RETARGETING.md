# Site retargeting: a consent-first spec for the front page

Status: **proposal, not decided, not built.** Nothing in this file is to be implemented until the owner answers question 1 (§10).

**Naming note.** This project's rule is to name no other product. This spec is about advertising networks, so it names them: they are the subject here and only they are named. Nothing else is.

**Not legal advice.** The law section states what the cited texts say. A lawyer must read §2 and the privacy page text (§6) before launch.

## 0. The conflict this spec has to resolve

Two standing decisions say the opposite of this request:

- Q202 (2026-11-12): the full website is built "static, no trackers"; the rules for the site add no third-party scripts or fonts fetched at view time.
- "No telemetry, ever" (2026-10-07), repeated in README, the logging and profiling specs and `docs/privacy.md`.

Retargeting is a tracker by definition. If the owner approves it, the approval is an **exception for the marketing site only**, written down as a new decision, and the product keeps its rule unchanged (§5). Until then this spec is a plan on a branch. Today the page ships `Content-Security-Policy: default-src 'self'; script-src 'self'` and `Referrer-Policy: no-referrer`, which block every network below; §4.7 says what changes.

## 1. What retargeting means here

### 1.1 Who is marked, for which ads

Only a visitor who pressed **Accept** in the banner (§4) is ever marked. Marks (events), in order of how much they say about the visitor:

| Mark | Fired when | Used for |
|---|---|---|
| `view` | the front page (any language) is shown | the broad audience: "saw the page, did not install" |
| `install_copy` | the install line's copy button is pressed | the high-intent audience; also the nearest thing we have to a conversion |
| `docs_visit` | a link to the documentation or the getting-started guide is followed | the middle audience |

No other event. No scroll depth, no timing, no form data (the site has no forms). `docs_visit` is fired by the site page when the link is clicked; the docs themselves carry no tag (§5).

Later ads: a reminder to the `view` audience excluding the `install_copy` audience; a "how to install on a GB10" ad to the `docs_visit` audience. Ads link back to the site with UTM parameters; the site never reads them (§8).

### 1.2 Networks compared

Audience: developers and people who run models on their own hardware. Lifetimes and names below come from the vendors' pages where they are public and from cookie-register sites where the vendor page is a login or script page; **a build row re-checks each line against the vendor's page on the day it is built** and the privacy page lists what the check found, not this table.

| Network | What the tag sets on our site | Where else it identifies the visitor | Lifetime (as listed) | Server-side / cookieless variant | Fit |
|---|---|---|---|---|---|
| Google Ads remarketing | first-party `_gcl_au` (also `_gcl_aw`, `_gcl_dc` when a click id is present) | `IDE` on the ad domain when ads are served | `_gcl_*` 90 days; `IDE` 13 months EEA/UK (Google's cookie page, <https://business.safety.google/adscookies/>; register: <https://kukie.io/blog/google-ads-cookies-compliance-guide>) | enhanced conversions and server-side tagging need a server we do not run; a "consent mode" without cookies sends pings and still needs consent here | widest reach, search lists, YouTube; the audience mix is general |
| Reddit Ads pixel | first-party `_rdt_uuid`, click id `_rdt_cid` | Reddit's own cookies when signed in | `_rdt_uuid` 90 days (register: <https://leadtrackr.io/learn/advertising-click-ids>) | Conversions API exists, needs a server | the communities where local-model builders talk; low entry budget |
| LinkedIn Insight Tag | `li_adsid`/`li_fat_id` first-party | `bcookie`, `lidc`, `li_sugr`, `UserMatchHistory` on the LinkedIn domain | session to 6 months, several 1 year (LinkedIn's table, <https://www.linkedin.com/legal/l/cookie-table>) | Conversions API, needs a server | job-title targeting, high price per click |
| X pixel | first-party `_twpid`, `_twclid` | `personalization_id`, `muc_ads` on X domains | about 13 months (register: <https://www.cookieconsent.com/cookies/vendors/twitter-pixel/>) | Conversions API, needs a server | audience in this field has thinned; later option |
| Meta pixel | first-party `_fbp`, `_fbc` | cookies of the signed-in network | `_fbp` 90 days (register: <https://www.cookieconsent.com/cookies/fbp/>) | Conversions API, needs a server | weak fit for developers; later option |
| Microsoft Advertising UET | `_uetsid` (1 day), `_uetvid` | on Microsoft domains | `_uetvid` 13 months (register: <https://www.cookieconsent.com/cookies/uetvid/>) | needs a server | search on one engine and one professional network; later option |

Plain finding: **no network gives a retargeting audience without an identifier in the browser.** Server-side variants only move where the event is sent from; they need a server we do not have (the site is static) and need the same opt-in. There is no honest "cookieless retargeting": cookieless pings are still covered by the same law (§2.1).

### 1.3 Recommendation

1. **First: Reddit Ads pixel.** The audience that cares about running a model on its own box is there; entry cost is small; one first-party cookie plus the network's own.
2. **Second: Google Ads remarketing.** Reach and search lists; the tag is the best documented.
3. Later options, each its own owner decision and its own privacy page lines: LinkedIn, X, Microsoft, Meta.

Each network added is one more company named on the privacy page and one more origin in the page policy (§4.7). Start with one if the owner prefers; the loader (§4.4) takes any number from one config file.

## 2. Law, plainly

Publisher: in the EU. The rules below apply to every visitor of a site published in the EU; the page does not try to know where the visitor is (a static site cannot do that without another request), so **one rule for everyone: the strictest one**.

### 2.1 EU

- **Opt-in before anything is stored or read.** Article 5(3) of the ePrivacy Directive 2002/58/EC (as amended by 2009/136/EC) requires the user's consent to store information on, or read it from, the terminal, unless strictly necessary for a service the user asked for. Advertising is not. The EDPB reads "store" and "read" widely: it covers cookies, pixels, device identifiers and URL-parameter tracking (Guidelines 2/2023, <https://www.edpb.europa.eu/system/files/2023-11/edpb_guidelines_202302_technical_scope_art_53_eprivacydirective_en.pdf>). Therefore **no request to an ad network may leave the browser before Accept**, not even an image ping.
- **What consent is.** GDPR Article 4(11) and Article 7, Recitals 32 and 42, and the EDPB's Guidelines 05/2020 on consent: freely given, specific, informed, unambiguous, by a clear act. No pre-ticked box (CJEU, Planet49, C-673/17). No "continue browsing" as consent. No wall that blocks the site until accept; the page works with everything refused (§4.6).
- **Refusing as easy as accepting.** Withdrawal must be as easy as giving it (GDPR Article 7(3)). The French authority's guidelines of 17 September 2020 add: a refuse button at the same level and weight as accept on the first layer, and the choice kept no longer than about six months before asking again (<https://www.cnil.fr/en/cookies-and-other-trackers>). We follow both.
- **Recorded.** The site must be able to show that consent was given (GDPR Article 7(1)): the choice, its date, the policy version it saw. Kept in the visitor's own browser (§4.5); the site stores nothing on a server.
- **Informed.** GDPR Article 13 and Planet49: the privacy page names each cookie, its purpose, its lifetime, and each company that receives data, plus the controller (§6).
- **Global Privacy Control and Do Not Track.** Not binding in the EU, but we treat `navigator.globalPrivacyControl === true` or `navigator.doNotTrack === "1"` as a **refusal**: no banner choice is needed, nothing is loaded, and the banner may be hidden with a settings link still present. A visitor with the signal on may still press Accept in the settings (their act wins over the default).

### 2.2 Visitors from elsewhere

- **UK.** The Privacy and Electronic Communications Regulations 2003, regulation 6, plus UK GDPR: same opt-in for advertising cookies. A 2025 Act relaxed the rule for some statistics cookies; it did not relax it for advertising (the build checks the current text).
- **US states.** California's CCPA/CPRA treats sharing for cross-context behavioural advertising as an opt-out right, with a "Do Not Sell or Share" route and the duty to honour an opt-out preference signal such as Global Privacy Control (regulations §7025; the signal is described at <https://globalprivacycontrol.org/>). Several other states follow with universal-opt-out duties. Our opt-in default and our GPC-as-refusal already satisfy these; the privacy page carries one sentence that "cookie settings" is also the opt-out route.
- **Everyone else.** The strictest rule applies; there is no geo switch.

### 2.3 The publisher

A GDPR controller is a named legal or natural person. The owner's decision Q200 says the entity does not exist yet. A named controller and a postal contact on the privacy page (and, in some EU states, an imprint) are required before launch. See §7 and question 3.

## 3. What the visitor sees

- First visit, no stored choice, no GPC/DNT: a banner, bottom of the viewport, over no content, two buttons of **identical size, weight and style**: "Accept" and "Refuse", and a link "Details" to the privacy page. Nothing else in it. No pre-selected toggles, no per-network switches on the first layer (a per-network list is on the privacy page).
- After a choice: banner gone; a footer link "Cookie settings" (every language) reopens it; it shows the current choice and the same two buttons.
- The page works fully with everything refused. Nothing is gated, nothing nags again until the choice expires.

## 4. Design

### 4.1 Where it fits

The site is built by `website/src/website_builder.py` from `website/src/index.template.html` and `website/i18n/<lang>.json` (20 languages, 141 keys today, `website/src/languages.json`); output goes to `website/<lang>/index.html`. `website/copy.js` and `website/init.js` are the only scripts. This spec adds, and does not rewrite: `website/consent.js`, `website/networks.json`, a template block, strings in each language file, a privacy page template. It must fit whatever the parallel front-page rewrite produces: it uses only the footer slot and a body-end block, nothing in the page's sections.

### 4.2 Strings

Keys under `consent.*` and `privacy.*` in every `website/i18n/<lang>.json`; the same key set in all 20 (a test, §9). Banner: title, one sentence, `accept`, `refuse`, `details`, `settings` (footer), `close`, plus the current-state line.

### 4.3 State

`consent.js` exposes `get()`, `set("accepted"|"refused")`, `clear()`, `expired()`, `signal()` (true when GPC/DNT asks to refuse). Pure functions, no DOM, so a plain `node --test` can run them.

### 4.4 Loader

`networks.json` lists, per network: `name`, `company`, `script` (https URL), `id` (empty until the owner fills it), `cookies` (names, lifetime, purpose), `events`. The loader injects a network's script **only if** state is `accepted`, there is no GPC/DNT refusal, and `id` is non-empty. On refusal or withdrawal after an earlier accept: the loader stops, deletes the cookies it knows by name on our domain (it cannot reach the network's own domain; the settings text tells the visitor that and links each network's own opt-out page), and reloads nothing. Events (`view`, `install_copy`, `docs_visit`) go through one function `mark(name)` that is a no-op unless accepted. `copy.js` calls `mark("install_copy")` when its copy button fires; this is its only change.

### 4.5 The one cookie

One first-party item: `rg_consent` = `v1.<accepted|refused>.<YYYY-MM-DD>`; `Secure; SameSite=Lax; Path=/; Max-Age` 180 days; no identifier in it. If cookies are blocked the choice is kept for the page view only. This item is strictly necessary to honour the visitor's choice; the privacy page says so and lists it. A refusal sets **only** this item and nothing else.

### 4.6 Fallback

JavaScript off: no banner, no network, no events; the page is the static page it is today. Everything refused: identical to today.

### 4.7 Page policy and referrer

The meta Content-Security-Policy is static, so it must name the allowed network origins in `script-src`, `img-src`, `connect-src` ahead of time; that grants permission, it does not cause a request. A test pins that the origins in the policy are exactly the ones in `networks.json` (no wildcard). The meta `referrer` stays `no-referrer`; a network may need the page address for audience building; the owner decides whether to relax it for the front page only (question 6). Fonts remain local.

## 5. Limits

- **The site only.** The front pages (`website/<lang>/index.html`) and the privacy page. Not the product: `ragon`, the node, the desktop app and the docs search keep **no telemetry, no analytics, no tags, ever**, and the privacy page says so in those words (§6).
- **Docs pages.** The MkDocs documentation under `/docs/` carries no tag. In particular never on a page that shows under an install or security heading. Whether the docs get any tag at all is question 4; the default is none, and `docs_visit` is fired from the link on the front page instead.
- No tag manager. No third-party consent script. No session replay, fingerprinting, heat maps, A/B tools, social buttons or embeds. No retargeting from the repository's own pages.

## 6. Privacy page (proposed text; one page per language)

`website/<lang>/privacy/index.html`, linked from the banner and the footer. English text to translate:

> **Privacy**
>
> **The product.** Ragon, the node, the desktop app and the documentation search send no usage data, counts or crash reports anywhere. Nothing on this page changes that.
>
> **This website.** By default, nothing is stored on your device except one small item that remembers your choice, and no request leaves for any other company. If you press Accept, we load the advertising tags listed below so we can show our ads to people who visited. If you press Refuse, or your browser sends a Global Privacy Control or Do Not Track signal, nothing else is stored or loaded.
>
> **Your choice.** It is kept for 180 days, then we ask again. You can change it at any time with "Cookie settings" in the footer. Withdrawing stops the tags loading from then on; to delete what a company already holds about you, use the opt-out link in its row.
>
> **What is set** (one row per cookie, generated from the same file the page uses): name, who sets it, purpose, lifetime, the receiving company and its policy link.
>
> **Who is responsible.** `<controller name and postal address: owner to supply>`; contact `<address: owner to supply>`. The legal bases are your consent (GDPR Article 6(1)(a)) and, for the one choice item, our legitimate interest in honouring your choice.
>
> **Your rights.** Access, rectification, erasure, restriction, portability, objection, and complaint to your data protection authority. For California and similar laws: "Cookie settings" is also how to opt out of sharing.

A test makes the table unable to drift from the loader (§9, rows 2 and 9).

## 7. What the owner does himself

No values here; each is something only the owner can do.

1. Decide §10 question 1.
2. Create the advertiser account at each chosen network, under the owner's own identity and payment.
3. Create the pixel or tag in each account and put its id into `website/networks.json` (empty until then; empty means nothing loads).
4. Name the controller (a legal person or himself) and the postal and e-mail contact for the privacy page; add an imprint if the controller's country requires one.
5. Have a lawyer read §2 and §6.
6. Decide the budget and the first ad (outside this spec).
7. Enable the new decision in DECISIONS.md and the privacy statements of the README and `docs/privacy.md` (the sentence "the website is the one exception, opt-in only").

## 8. Measurement without another tracker

- **Returning visits and conversions** come from the ad network's own reports, which cover only consented visitors. We read them in the network's dashboard; nothing is added to our site for it.
- **Installs** come from the public release download counts of the repository (the release API), read by hand weekly, not from the site; and from the repository's traffic page seen by the owner.
- **Campaign comparison** by UTM parameters on ad links; they appear in the network's report and the repository traffic referrers. The site itself never reads them.
- **Consent rate** is not measured (it would need a counter). If the owner wants it, it is a one-off manual count in a browser test, not a server count.
- Success rule to set before spending (question 7): for example, cost per install under an owner-chosen figure after 4 weeks, otherwise switch off and remove the tags.

## 9. Rows

Each row: one component or one file pair, under about 150 changed lines, with a check that needs no judgement. "R" = local model (Ragon), "H" = haiku. Rows depend on the order shown. Files in `website/` already belong to the docs team in CODEOWNERS; any new top-level path needs its CODEOWNERS line in the same commit.

| # | Who | What | Files | Check |
|---|---|---|---|---|
| 1 | R | consent state functions (§4.3), GPC/DNT, expiry | `website/consent.js`, `tests/website/consent.test.js` | `node --test`: set/get round trip; expired after 180 days; GPC true forces `refused`; a refusal writes exactly one item |
| 2 | R | networks config with empty ids, one example per recommended network | `website/networks.json`, `tests/test_website_networks.py` | JSON schema test: every entry has name, company, https script, cookies with lifetime, events; ids all empty in main |
| 3 | R | loader (§4.4) with a fake document | `website/consent.js` (loader part), test file | node test: refused or empty id or no state: zero scripts and zero images appended; accepted + id: exactly that script; withdraw: loader inert |
| 4 | R | `mark()` and the `copy.js` hook | `website/consent.js`, `website/copy.js` (< 10 lines) | node test: `install_copy` mark only when accepted; the copy button still copies |
| 5 | R | banner markup in the template, banner CSS | `website/src/index.template.html`, `website/style.css` | python test on the built page: two `<button>` with the same class list and no `ghost`/`primary` difference; the CSS has one rule block for both; no pre-checked input |
| 6 | R | banner behaviour: show if no choice and no GPC, hide on choice, Escape and focus return | `website/consent.js` | node test with fake DOM: shown/hidden as stated; tab order accept/refuse/details |
| 7 | R | footer "Cookie settings" link in every language | template + builder | test: every `website/<lang>/index.html` has the link and the same banner ids |
| 8 | R | English strings `consent.*`, `privacy.*` | `website/i18n/en.json` | test: all keys present, no empty value |
| 9 | R | privacy page template and builder step; cookie table generated from `networks.json` | `website/src/website_builder.py`, template | test: for every cookie in `networks.json` its name, lifetime and company appear in the built English page; the sentence about the product is present |
| 10-13 | R | translations of the new keys, five languages per row (≈70 lines each) | `website/i18n/*.json` | test: identical key set in all 20 files; every non-English value differs from the English one except proper names; same placeholders |
| 14 | H | translation review of banner and privacy strings, all languages: wording equal in force for both buttons; the product sentence intact | the same files | reviewer lists each language OK or the exact fix; no machine check, so haiku |
| 15 | R | page policy edit (§4.7) | `website/src/index.template.html` | test: the origins in the policy equal the origins in `networks.json`; no `*`; default-src stays `'self'` |
| 16 | R | product sentence in the repository privacy docs | `docs/privacy.md` | test: the exact sentence is present |
| 17 | R | no-request test | `tests/website/no_third_party_before_consent.test.js` | node test over the built page: before any choice, after Refuse, and with GPC, a recorder of all script/img/fetch/beacon calls sees zero non-self URLs; after Accept with a test id exactly the declared URL |
| 18 | H | real-browser pass at 1440, 768, 390 px, with network log, in two languages including a right-to-left one; screenshots; banner does not cover content | none (a report) | network log shows zero third-party requests on first paint and after Refuse; screenshots attached |

Not fit for the local model: row 14 and row 18 (judgement and a browser). Never opus. Rows 1-9 and 15-17 are mechanical with exact checks. 18 rows in total: 16 for Ragon (rows 10-13 count as four), 2 for haiku.

## 10. Questions for the owner

1. **Which rule wins:** Q202 "static, no trackers" and "no telemetry ever", or this request? Default: the tracker rule stays for the product and the docs; the marketing front page may carry opt-in advertising tags under this spec; recorded as a new decision. If the answer is the old rule: this spec stays on the branch.
2. **Networks.** Default: Reddit first, Google second, none of the rest.
3. **Who is the controller** while no entity exists (Q200)? Default: block launch until one is named.
4. **Any tag on the docs pages?** Default: none, ever.
5. **Choice lifetime.** Default: 180 days for both choices.
6. **Referrer.** Default: keep `no-referrer`; the network audience still builds from the tag.
7. **Success rule and budget** before the first ad. Default: no ads without a stated cost-per-install ceiling.
8. **GPC/DNT as refusal.** Default: yes, no banner shown.
