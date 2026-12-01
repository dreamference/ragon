# Dec 1 GitHub Pages improvement spec

**Proposed · 2026-12-01 · public baseline v0.9.9**

This is the owner's "Dec 1 GitHub Pages improvement spec". Sections 1 to 6 are the platform design; sections 7 to 9 are research sections (install box, three front-page changes, lessons from viral AI projects); section 10 is the build order; section 11 collects the owner questions. Owner rulings of 2026-12-01 are applied throughout (see 6.0).

Keep **Frontier AI on hardware you own** as the official tagline. In public text the node machine is always called **DGX Spark** (never the chip name alone), and other makers' machines with the same chip are named "DGX Spark and compatible machines" followed by the maker logos. Show visitors which machines serve the model, which devices connect to it, and which options ship in a future release. Give the same answer on the front page, in the docs, on GitHub and in link previews.

## 1. Release truth

Checked against the [published v0.9.9 release and assets](https://github.com/dreamference/ragon/releases/tag/v0.9.9), the tagged installers, the [v0.9.9 release notes](DREAMFERENCE_RELEASE_0.9.9.md), public docs and [AGENTS.md](../AGENTS.md). At audit time GitHub's latest endpoint also returned v0.9.9. The 2026-12-01 plan and decisions resolve scope where the older [Windows](DREAMFERENCE_WINDOWS_NODE.md), [Mac](DREAMFERENCE_MAC_NODE.md) and [platform quality](DREAMFERENCE_PLATFORM_QUALITY.md) drafts differ. Use release artifacts, clean-install checks and resolved release gates as publish evidence.

| Platform | Model server in v0.9.9 | Client or integration in v0.9.9 | Desktop in v0.9.9 | Planned change |
| --- | --- | --- | --- | --- |
| NVIDIA DGX Spark and compatible machines, 128 GB, Linux arm64 | Available on documented DGX OS 7 or supported Ubuntu 24.04 with Docker and NVIDIA Container Toolkit | Terminal on the node or against another node | Separate `ragon_0.9.9_arm64.deb` on a supported desktop | Automatic desktop co-install coming in 0.9.10, subject to release asset and install checks |
| Linux arm64 without an eligible DGX Spark or compatible machine | — | Available, `ragon-aarch64-unknown-linux-gnu.gz` | Separate arm64 Debian package on a compatible system with dependencies and sandbox setup. Package architecture and inference eligibility are independent | Automatic desktop co-install coming in 0.9.10 |
| Linux x86-64 | — | Available, `ragon-x86_64-unknown-linux-gnu.gz` | No published amd64 desktop binary for v0.9.9. The browser can use the web UI | Target 0.9.10 for an amd64 desktop build and co-install. Main's installer accepts amd64 packages. Display “Coming in 0.9.10” for this architecture after scope confirmation |
| macOS Intel | — | Available, `ragon-x86_64-apple-darwin.gz` | Ad-hoc-signed, unnotarized preview for macOS 12+, `Ragon-0.9.9-x64-preview.dmg` | No Intel node release planned |
| macOS Apple silicon | — | Available, `ragon-aarch64-apple-darwin.gz` | Ad-hoc-signed, unnotarized preview for macOS 12+, `Ragon-0.9.9-arm64-preview.dmg` | Node tiers below. Use the Metal node's own OS floor |
| Apple silicon, 128 GB full node tier | — | As Apple silicon above | As Apple silicon above | **Node coming in 0.9.10**, gated preview. Use qualified chips and the release's minimum macOS. Full qualification is a 1.0 gate |
| Apple silicon, 64 GB entry node tier | — | As Apple silicon above | As Apple silicon above | **Node coming in 0.9.10**, gated entry-tier preview. Require an explicit per-tier ship decision and install proof. Publish release-tested context and concurrency limits |
| Apple silicon, 32 GB compact node tier | — | As Apple silicon above where client OS requirements are met | As Apple silicon above | **Target 0.9.11**, single conversation. Internal planning until the deferred small-model study and compact tier gate support the claim. When confirmed, say “Coming in 0.9.11” with its own quality and model limits |
| Windows 11 x64 | — | Unsigned preview, `ragon-x86_64-pc-windows-msvc.gz` | Unsigned preview, `Ragon-Setup-0.9.9-x64.exe` | Qualifying Strix Halo below. Other hardware follows its own release proof |
| Windows 11 arm64 | — | Unsigned preview, `ragon-aarch64-pc-windows-msvc.gz` | Unsigned preview, `Ragon-Setup-0.9.9-arm64.exe` | No named node release for Windows on Arm in this plan |
| Windows 11, AMD Strix Halo x64 | — | As Windows x64 above | As Windows x64 above | **Node coming in 0.9.10**, gated preview for qualified Ryzen AI Max+ 395 / 128 GB. Full platform qualification and signing are 1.0 gates |
| Phone browser | — | Mobile web UI over a reachable node | — | Separate setup from the phone messengers |
| Signal mobile | — | Opt-in Linux node bridge, linked device, Note to Self | — | Tie advertised support to the bridge host and release |
| Matrix mobile | — | Opt-in private homeserver on the node over the user's tailnet | — | Tie advertised support to the bridge host and release |
| Telegram mobile | — | Opt-in paired bot, optional Mini App on the private network | — | v0.9.9 upgrade requires pairing again on nodes with accounts enabled |
| Discord mobile | — | Shipped opt-in in v0.9.9, private paired bot via direct message. Release notes record that the phone path awaited a manual check | — | Require a manual phone check before main strip promotion. Pair again on upgrade to v0.9.9 with accounts enabled |
| Visual Studio Code | — | Documented stdio MCP endpoint using a compatible extension and a host with `ragon-admin mcp` | — | Keep the integration claim scoped to MCP |
| JetBrains IDEs | — | Same documented stdio MCP path. List individual IDEs after verifying their configuration | — | Keep the integration claim scoped to MCP |

Preview desktop builds downloaded manually have OS first-run prompts. Windows 11's Smart App Control restrictions apply to the unsigned preview. Link the complete signature and sandbox notes. Clients need a reachable node for inference. V0.9.9 enables local node accounts by default. Keep “No cloud account” distinct from local sign-in and explain optional network features and third-party messenger traffic in the privacy guide. The release check reproduced a v0.9.9 on-node CLI first-run failure after first-account creation. Before publishing a copy-and-run flow, verify the first account and the next CLI launch on the release it installs. The 0.9.9.1 fix was in the release pipeline at audit time.

**Publication state.** Derive available rows from a public stable release, its checksummed assets and its qualification record. Coming rows have a named target release and describe the role explicitly. Keep unassigned or unconfirmed rows in the technical matrix with their evidence state until a public target is approved. The 0.9.10 plan includes Windows and Mac node lanes, quality and memory-pressure gates and three RC nights. Site rollout follows evidence, without marketing dates. On the compact tier the deferred study precedes the ship decision. Show its research target in this spec only until the owner confirms the release claim. Repeat the evidence check before the initial build and each promotion.

Setup sources are [Installation](../docs/get-started/installation.md), [Desktop installation](../docs/apps/desktop/install.md), [Phone messengers](../docs/apps/messengers/overview.md), [the MCP reference](../docs/reference/admin.md#ragon-admin-mcp) and the [v0.9.9 installer](https://github.com/dreamference/ragon/blob/v0.9.9/install.sh). The 2026-12-01 plan of record is `scratch/reports/plan-0910.md`. Its node scope and the compact and desktop decisions are summarized in the job report.

## 2. First screen and sharing

| Option | Headline | Sub-line |
| --- | --- | --- |
| A · recommended | **One model on your desk. Ragon on your other devices.** | Run the model on a DGX Spark today. Code from Linux, macOS or Windows, or ask from your phone. |
| B | **Put your AI on your desk. Take Ragon with you.** | Your own node serves the model. Use Ragon in your terminal, desktop app, browser or a phone messenger you enable. |
| C | **Code here. Run the model on hardware you own.** | Use Ragon on Linux, macOS and Windows. Serve the model on a DGX Spark today, with qualifying Windows and Apple silicon nodes coming in 0.9.10. |

A makes the two roles memorable enough to repeat and answers the first question about a laptop or phone in one line. Keep the official tagline once as the hero's brand line. When node previews ship, update A's sub-line from release facts and keep the preview labels. Keep the standard page title independent of the current node list.

Use the existing centered hero, nearly black neutral surfaces, orange primary action, current spacing and typography, and one live Ask/Work product view immediately after the install area. Keep logo colours inside their individual approved artwork. Use small line icons for controls, with the established 24 px grid and two-pixel stroke. Use the real product UI as the source for the live view, with local canned data, selectable text, theme adaptation, keyboard controls and no requests or storage. Logo assets stay outside live-view containers.

**Runs on.** Build a single wrapping band with visible role labels. **Devices you can use** contains the approved Linux, macOS and Windows marks. Place “Windows 11 client preview” in normal UI text near its option. **Hardware that serves the model** shows the approved NVIDIA mark and a DGX Spark eligibility label. On the same row, show a separate status for approved Windows/AMD and Apple silicon entries reading “Coming in 0.9.10”. Place the eight DGX Spark makers one level down inside “DGX Spark systems”, with real marks linking to eligibility details. Keep phone and IDE marks near their integration links in the docs and the relevant surface cards. Use approved logo files paired with accessible labels. Assets pending rights stay out of any logo row. Eligibility, installation and setup stay accessible through normal headings and links. At 390 px, wrap or stack to respect minimum logo sizes. Let the product view follow the compact hero on mobile, with the full maker list in the hardware details.

**README hero.** Use the recommended headline and tagline with a generated image of the live demo, then the short support line, the verified install entry points and a link to the compatibility table. Put real approved marks beside linked platform labels where sizing permits. Use status badges for “DGX Spark node available”, “macOS desktop preview”, “Windows 11 client and desktop preview” and “Node previews coming in 0.9.10”. Badges are version or state labels and link to matching matrix rows. Preserve the existing DGX Spark anchor as a compatibility link. Mobile-width README render shows platform and role before the image link.

**Social preview.** Use a 1200×630 card with Ragon's mark, the official tagline, a crop of the same self-contained real product view, and “Model on your DGX Spark today · Clients on Linux, macOS and Windows”. Include only approved marks that remain legible in a thumbnail. The preview can use Ragon's mark alone while third-party rights are pending. Refresh copy on node qualification and only name released nodes in the current-status line. Provide locale-matched Open Graph title, description, image alt, locale and URLs, and matching large-card metadata. Give each card a stable versioned URL and update the legacy fallback too. Generate from the headless site component, independent of any physical display. Check card text against the release facts before publication.

**GitHub repository description.** “Open-source coding agent. Run the model on your own node and use Ragon from Linux, macOS, Windows or your phone.”

## 3. What do you have?

Use the research recommendation of a short terms line and a full-width command field, with tabs, **Copy install command**, **Read the script** and **Verify checksums**. Link verification to matching signed checksum instructions. Show what happens next for the selected role. On the DGX Spark path, list the one-time setup prompt, model download and the first verified command, including local sign-in. Include the download size now and add timing after separate reference runs for node and client. One copy action receives accent emphasis. After a successful clipboard write, announce “Copied. Paste into your terminal and press Enter.” On failure, select the command and give keyboard and touch copy instructions. Keep the command left-to-right even in Arabic and Urdu. Wrap the container, preserve shell text exactly and test copy at 390 px. Local platform detection may suggest a client tab. Choose the node role explicitly. Preserve normal links and visible commands when scripts are unavailable. Use native accessible controls or a complete keyboard-operable tab pattern with a live copy result. Let a link to a selection reopen the same role without a cookie.

| Picker choice | Exact released command | What the visitor gets |
| --- | --- | --- |
| DGX Spark · serve the model | `curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh \| bash -s -- --role node` | Node software, first model download and setup. Show “DGX Spark · about 20 GB download · uses sudo · never reboots itself.” Offer verification and the separate arm64 app package in v0.9.9 |
| Linux arm64 or x86-64 · connect to a node | `curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh \| bash -s -- --role client` | Terminal client. Link the separate arm64 desktop package or the web UI according to architecture and release |
| Mac, Apple silicon or Intel · connect | `curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh \| bash -s -- --role client` | Terminal client plus matching unsigned desktop preview. Needs a reachable node |
| Windows 11 x64 or arm64 · connect | `irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 \| iex` | PowerShell installer for the client plus matching unsigned desktop preview. Show preview and first-run policy details before copy |
| Qualified Strix Halo / Mac · serve the model | Show “Coming in 0.9.10” and the release feed. Offer the corresponding released client path above | Show eligible targets and preview scope. Once released, use the exact signed-checksum release install path verified on the target. Planned role options remain drafts until that evidence exists |
| 32 GB Mac · serve the model | Offer the released Mac client path above | When the compact tier earns its named release claim, show its single-conversation scope and the release feed |
| Phone or IDE | Link the supported setup procedure | Messenger setup happens on the node and starts off. IDE setup uses a compatible MCP client |
| No eligible node | Link **Try the live demo** and the [release feed](https://github.com/dreamference/ragon/releases.atom) | Try the interface with example data or follow releases without an account |

The command text in an implementation must contain the ordinary pipe with no Markdown escape. The two Linux roles are explicit because they have different effects. Verify copied bytes against the command provided by the release, along with next steps, package availability and flags. Keep the install-time estimate out until measured. The research suggests using public installer download counts before and after the change, with release and launch effects recorded. Use that comparison as a directional proxy. Keep tracking out of the picker.

**Documentation layout.** Put the role explanation and a compatibility link before installation commands. Make the release-truth table the model for the public compatibility page. Group node, client, desktop and integrations with headers that persist on small screens. List architecture, requirements, package/command, status, release and limitations. Link each row to its install or setup guide and its script where applicable. Explain what DGX Spark means in the dedicated prerequisites section. Change generic prose to “Ragon node”, “your node” or “the node that serves the model”, and retain correctly scoped DGX Spark setup, benchmarks and hardware-specific constraints.

## 4. Official logo inventory

Each mark is an official, unaltered file from the rights holder. An owner-approved list scopes which makers to show. The owner stated on 2026-12-01 that they hold permission for the eight maker logos (recorded as the owner's statement; the grants and the artwork files still go into the manifest). The brand conditions of every other mark stay as written below. Marks are real logos everywhere, never text placeholders (owner ruling 3). The rights holder's published terms or written grant govern each use. Keep ordinary compatibility labels and instructions accessible in text. A visual logo slot either renders its approved asset or is absent. Never substitute stylized text, a generic icon, an emoji, a recreated wordmark or artwork from a logo aggregator. Phrases such as “Runs on” label factual compatibility at the section level. Add no “Works with”, partner, endorsement or certification lockup without the applicable program's authorization. Match the mark to the product or company being identified.

| Mark | Official source and file to obtain | Rules and clearance |
| --- | --- | --- |
| NVIDIA · DGX Spark maker and platform | [Logo and Brand Guidelines](https://www.nvidia.com/en-us/about-nvidia/legal-info/logo-brand-usage/). Official vertical `nvidia-logo-vert.svg`, or authorized `nvidia-logo-horz.svg`. Use the same mark for the maker and DGX Spark platform if cleared for both | Written authorization required, even for a logo garden. Two-colour preferred, official alternate only. Clear space at least the height of the “n”, published 1:10 contrast and digital minimum heights of 38 px vertical or 13 px horizontal. Keep the eye and wordmark together |
| Acer · Veriton GN100 | [Acer legal notice](https://www.acer.com/legal/index.html). Request the official Acer master wordmark SVG and digital kit directly | Commercial graphics use requires written permission. Use only kit-approved colours, minimum and spacing. Public legal page gives no numerical dimensions |
| ASUS · Ascent GX10 | [ASUS press kit](https://press.asus.com/media/corporate-assets) and [official terms §1.4](https://www.asus.com/terms_of_use_notice_privacy_policy/official-site/). Select ASUS Logo, official white for dark and grey for light, or request the equivalent official SVG and digital rules | Site terms grant no logo rights. Written consent, permitted colours, minimum and padding needed from the branded kit |
| Dell · Pro Max (DGX Spark compatible) | [Dell trademarks](https://www.dell.com/en-us/legal/lp/trademarks) and [brand guidelines](https://delldesignsystem-pc1.us.dell.com/partners/brand). Request the permitted primary digital maker asset. Official brand page identifies the Dell Technologies mark, with the blue RGB example named `DellTech_Logo_Prm_Blue_rgb.png` on the trademark page | Prior written permission. Confirm which corporate or product mark the grant covers. Follow the shipped rules for colour, minimum, clear space and attribution. A certification mark's dimensions do not establish the corporate mark's dimensions |
| GIGABYTE · AI TOP ATOM | [Logo and Brand Guidelines](https://www.gigabyte.com/About/logo-brand-usage). Official current GIGABYTE wordmark from the brand download | Prior written approval for the materials. 140 px wide digital, one capital G height clear on every side. Use supplied blue or black/white variant as approved. No effects, enclosure, distortion or attached tagline |
| HP · ZGX Nano | [Brand Central](https://www.hp.com/us-en/hp-information/brandcentral.html) and [authorized-logo terms](https://www.hp.com/sg-en/terms-of-use.html). Request the sanctioned HP corporate logo digital SVG | Separate written agreement. At least 20% clear space on each side under the public usage rule. Use supplied colour variant, never on a conflicting background, and record the agreement's digital minimum |
| Lenovo · ThinkStation PGX | [Lenovo Brand World](https://brandworld.lenovo.com/visual-identity/logo/). Approved horizontal Lenovo logo without tagline from the official kit | Confirm external logo approval with the Brand Help Desk. At least 100 px wide digitally, clear space measured by the width of the “L”. Use a supplied colour variant on a contrasting background. Keep corporate logo and subbrand wordmarks separate |
| MSI · EdgeXpert | [MSI Logos](https://us.msi.com/page/msi-logos). Official horizontal corporate mark from “Download MSI Logos” | Public artwork guidance gives no clear grant for this use. Confirm permission and applicable digital minimum. Keep one shield width clear, use approved colour variants and keep lockup intact, without effects or slogan |
| AMD · Ryzen AI Max | [AMD marketing assets](https://www.amd.com/en/partner/browse-by-resource/marketing-materials.html), [Ryzen partner assets](https://www.amd.com/en/partner/browse-by-product/ryzen-resources.html) and [license terms](https://www.amd.com/en/legal/terms-and-conditions/media-library.html). Request the AMD corporate SVG and the Ryzen AI Max product SVG for the approved installation contexts | Published grant covers marketing products that include an AMD processor. Ragon software compatibility needs confirmation or a separate grant. Use only the colours, minimums and clear space for each mark supplied with the license. No endorsement |
| Apple / macOS | [Mac logo program](https://developer.apple.com/licensing-trademarks/mac-logo/), [artwork guidelines](https://developer.apple.com/licensing-trademarks/files/mac_logo_gdlns.pdf) and [Apple marks](https://www.apple.com/legal/intellectual-property/guidelinesfor3rdparties.html). Request the licensed colour Mac logo SVG for web and onscreen | Signed agreement required for the Mac logo. Minimum 35 px high, quarter-height clear space, white internal field and intact black border. Use at the same size and position as other compatibility marks and subordinate to Ragon. Apple corporate mark requires its own separate authorization. Prefer the Mac compatibility mark and use truthful incidental “for macOS” or “runs on macOS” copy |
| Windows 11 | [Windows trademark guidelines, pp. 4–6](https://cdn-dynmedia-1.microsoft.com/is/content/microsoftcorp/microsoft/mscle/documents/presentations/Windows_trademark_guidelines_2025.pdf) and [Microsoft legal](https://www.microsoft.com/en-us/legal/intellectualproperty/trademarks). Use the official Windows standalone brand symbol from the guidelines' “Get the Windows logo” kit | The published exception covers the standalone symbol next to other compatible platforms with “Windows” adjacent and fuller compatibility in text. Follow the 15.5 px symbol minimum, preferably one symbol width clear and at least half-width for standalone. Use supplied blue or white. The Windows 11 wordmark lockup and standalone promotional use outside the exception require separate permission. Never use the Start button asset |
| Linux | [Linux kernel FAQ](https://www.kernel.org/faq.html#can-i-use-the-word-linux-or-the-tux-logo) and [trademark guidance](https://www.linuxfoundation.org/legal/tm-usage). Obtain the original static Tux `sit3-shine.7.gif` from the creator's Linux 2.0 Penguins archive, with provenance. Encode as lossless PNG for publication | Original Tux artwork may be used commercially under its credit condition. Preserve proportions and original colour, keep credit available per terms. No published numeric minimum or clear space in the FAQ. Linux Foundation corporate branding requires its own clearance and is unnecessary |
| Visual Studio Code | [Official icon guidance and downloads](https://code.visualstudio.com/brand). Stable blue `vscode.svg` in the official icon archive, or supplied white `vscode-alt.svg` for contrast | Published use covers genuine documentation and links to the product. Keep 25% of the motif clear, no stretched or retinted art, added background or wordmark lockup. No numeric minimum on the page. Put it in the MCP how-to with the link to the IDE. Seek permission for a promotional strip or README hero |
| JetBrains IDEs | [JetBrains Brand Assets](https://www.jetbrains.com/company/brand/). JetBrains logo from the company ZIP for the group. For individually verified products, select that product's official SVG from the Product Logos ZIP, using the official icon for limited space | Minimum 24 px for the black square, half its width clear, approved light/dark variant, original proportions and link back. Confirm that use of the group logo for an integration and the chosen placement fall within the guidelines or obtain permission. No partnership claim |
| Signal | [Signal Brand Assets](https://signal.org/brand/). Official `Signal-Logo-Ultramarine.svg` or supplied black or white standalone variant from `Logo/SVG/` in the download | Minimum 26×26 px with half the logo size clear. Proportional scaling only. The visual-media clause requires written permission. Confirm site, docs and README placement with Signal before use |
| Matrix | [Matrix Branding & Assets](https://matrix.org/branding/). Official `matrix-logo.svg` from “Matrix Logos”. Select the official black or white treatment | Use the official aspect ratio and colours, link back and include the published trademark/non-affiliation notice. The [trademark policy](https://matrix.org/legal/trademark-policy/) allows truthful visual references to the protocol. State “works with” or “compatible with” in plain text without an affiliation claim. Page gives no numeric minimum or clear space |
| Telegram | [Telegram Logos and App Screenshots](https://telegram.org/tour/screenshots). Full-colour official `Logo.svg` from “Download Telegram Logos” | The page invites referential illustrations and forwarding buttons with clear non-representation. No numeric minimum or clear space published. Keep the supplied design. Use in explanatory docs under those terms and confirm promotion or co-branding separately |
| Discord | [Discord Brand Assets](https://discord.com/branding). Official full Discord colour/black/white vector lockup from the Brand Kit | Logo permitted as specified on the brand page. Apply the clear-space diagram and kit minimum where specified. Standalone Clyde only where brand context is established. No alterations, recolour, bot naming, imitation or endorsement. Confirm promotional uses beyond the published allowance and complete the phone check first |

Record the exact original filename, source URL, distribution grant and variants before adding a new asset. A protected or restricted kit can only be obtained through the rights holder. Unknown dimensions need the kit or written clarification before publication. Where no numeric rule is published, test legibility at final size and preserve ordinary padding. Retain the required credit lines with their notices using the approved destinations. Keep permission records outside the public tree and refer to them by non-personal approval ID.

**Repository layout.** Use `website/assets/brands/<mark>/<variant>.<ext>` for source files, and `website/src/brand-assets.json` for mark ID, official source, original filename, SHA-256, approvals and permitted surfaces, aspect ratio, minimum rendered size, padding, colour and attribution. Stage the approved subset into the MkDocs artifact at `/docs/assets/brands/` from the same manifest. Reference the checked-in assets from README. Place per-asset notices in `website/assets/brands/NOTICE.md` and link them in the appropriate surfaces. If a grant covers display but forbids public repository redistribution, adjust the build delivery with the owner before introducing the asset.

**Tests.** Extend the builder's checks, post-render `site_quality.py` and README lint to require an approved, correctly scoped manifest ID and a local, hash-matched file in every designated logo slot. Reject text-only marks, initials, CSS wordmarks, inline copies of third-party artwork outside the manifest, missing images, unapproved variants and offsite image URLs. Require an accessible name on the link or an alt when the logo supplies the label. Validate legibility, required notices, padding and size on light and dark backgrounds at both viewport sizes and in RTL. Shrink the number of columns or wrap when a row would breach minimum size. Extend the existing allowed-image rule to identify manifest marks explicitly. Test that withholding an approval removes the mark slot and preserves the underlying compatibility link.

## 5. Rollout and acceptance

1. **Settle the facts and rights.** Confirm current release assets, active plan and forthcoming preview scope. Create one machine-readable compatibility fact set, used by the website, MkDocs and generated fragments in README and the release notes. Include platform, architecture, role, verified package or command, status, release, limits and a pointer to evidence. Keep command strings out of translators' input. Start the rights requests concurrently. Add only approved assets and approved logo slots. A text-only compatibility table can ship independently of the marks.
2. **Update docs and release guidance.** Add a compatibility page to `mkdocs.yml` and update installation, quickstart, node, desktop, integration and FAQ paths in the audit. Retain incoming anchors and redirects. Distinguish prerequisites and service limitations by hardware and role. Update general introductions and the shared definition. In the release notes template introduce a “Platform availability” block after “What you get” with current rows, previews and future target releases. Update the active release's notes from verified artifacts and preserve published historical snapshots.
3. **Update the front page and GitHub.** Use current public support as the primary story. Assemble the picker, band, README, repository description and social metadata together. Regenerate the current and legacy locale routes and images from source. Keep a versioned fallback for prior links. Preserve old comparison data or setup recipes with explicit release and hardware scope.
4. **Translate before publication.** The website and its legacy routes cover en, zh, hi, es, ar, fr, bn, pt, id, ur, ru, de, ja, pcm, mr, vi, te, sw, ha and tr. Update both i18n trees and the shared definition as appropriate, including headings, menu descriptions, terms, installer labels, status chips, FAQ, call to action, accessible labels, card text and metadata. Translate “node” as the model-serving role and distinguish it from “client”, “desktop preview” and “coming in”. Preserve trademark spelling, architecture IDs, shell text and release versions. Check Arabic and Urdu RTL, CJK line breaks and longer translations. Keep the existing English MkDocs source in sync and preserve its existing locale behavior.
5. **Before deployment.** Run the full repository suite, the front page builder and strict MkDocs build. Assemble the same Pages artifact as [docs.yml](../.github/workflows/docs.yml). Run `website/src/site_static_check.py _site --skip docs` and `scripts/site_quality.py _site --out site-quality-before --no-sandbox`. Add build assertions for all 20 locale key sets, roles, preview and future states, command byte equality, maker assets, menus, link targets and social metadata. Check nav and legacy URLs against the built site. In headless Chrome verify the picker, focus, copying, no-script links, live product views, approved assets and page weight at desktop and mobile widths, in both themes and with locales including RTL. Confirm published package and verification links. Record the owner's rendered review through the site deploy gate before authorized deployment.
6. **Deploy and verify.** Dry-run the registered site gate with `coord-deploy site --ref <reviewed-sha> --dry-run` and use the registered gate for the actual rollout. After the reviewed SHA reaches live `build.txt`, run the post-deploy check against the live URL with `--expect-build <reviewed-sha>`. Confirm the live install paths, locale and legacy routes, preview card and docs links. The gate rolls back a failed verification and checks the restored build. Repeat release fact verification immediately before any coming row is promoted, and update the status-bearing surfaces in one change.

## 6. Owner rulings and decisions

### 6.0 Owner rulings of 2026-12-01 (applied through the whole document)

1. **Name.** The document, its specs/README entry and its pull request are called "Dec 1 GitHub Pages improvement spec".
2. **Wording.** Always "DGX Spark" instead of the chip name in all public text. For other makers' machines with the same chip the phrase is "DGX Spark and compatible machines", followed by the maker logos. The audit in Appendix A quotes strings that are live today; those quotes stay verbatim and each is replaced by the proposed wording when its step goes live.
3. **Logos.** Real product and company logos everywhere, never text placeholders. The owner stated on 2026-12-01 that they hold permission for the eight maker logos (the owner's statement; the brand conditions of the other marks stay as written in section 4).
4. **Star count.** Shown in the GitHub button at the top left of the front page (beside the version badge) and in the menu bar's Star button, put in at build time by the docs workflow (every release, refreshed daily), so the visitor's browser makes no request to another party; no telemetry. Format 1.2k above 999.
5. **Platforms not yet released** (Windows and Mac nodes) are shown in the platform strip with their logos, marked "Coming in 0.9.10".
6. **Other makers' same-chip machines:** "DGX Spark and compatible machines" and the maker logos.
7. **Star count floor:** none; shown from the first star.
8. **Timing.** Build and go live now, in steps, before 0.9.10. Wording fixes, logos, the star count and the install box go live as each is ready, each step through the deploy checks; the bigger pieces follow (section 10). Routine parts on the cheapest model.

### 6.1 The eight questions of the platform design: status

1. **Headline. ANSWERED by 6.2 ruling 9** (was OPEN), merged into the one headline question in section 11 (question 1) with the candidates of section 8.
2. **Pending marks. ANSWERED** by rulings 3 and 6: real logos, no text placeholders; the owner holds permission for the eight maker logos. What remains is work, not a decision: put the grants and the supplied artwork into the manifest before a logo slot renders (section 4 tests stay).
3. **Eight maker marks. ANSWERED** by the owner's statement of 2026-12-01 that they hold permission for the eight maker logos (NVIDIA, Acer, ASUS, Dell, GIGABYTE, HP, Lenovo, MSI). Recorded as the owner's statement; no grant text was seen by this spec.
4. **AMD, Mac and Windows. ANSWERED by 6.2 ruling 19 (the owner's statement).** Superseded default follows:  Default: request AMD and Mac grants; use the Windows standalone compatibility-symbol exception only in the qualifying multi-platform placement; seek permission for a standalone promotion or a Windows wordmark lockup; use Tux under its published credit terms. (The statement covers the eight makers only.)
5. **Integration marks. Signal and JetBrains ANSWERED by 6.2 ruling 19; the rest stays OPEN.** Superseded default for those two follows:  Default: the referential docs placements under published terms, with confirmation for Signal, JetBrains and promotional uses outside the VS Code, Telegram or Discord guidance. Hold Discord promotion until a manual phone check passes.
6. **Future tiers and Linux desktop. PARTLY ANSWERED** by ruling 5: Windows and Mac nodes appear in the strip with logos, "Coming in 0.9.10". Still OPEN, with the default: require explicit proof and approval before advertising the 64 GB Mac limits or the Linux amd64 desktop; keep the compact tier internal pending its deferred study, then use "Coming in 0.9.11" only if confirmed.
7. **Picker and launch. PARTLY ANSWERED** by ruling 8 (timing: now, in steps, each through the deploy checks). Still OPEN, with the default: explicit role tabs, a copy-first install box, the release feed for coming and no-hardware states, no telemetry; use public release download counts as a directional check; align the installer's final next-step line with the verified path; describe removal only when the matching instructions exist.
8. **Short install link. ANSWERED by 6.2 ruling 15 (keep the GitHub release link).** Superseded text follows:  Default: keep the existing GitHub release URL; prototype a short address only after verifying that it still resolves to the same signed release assets and that its measurement can be compared with the current path. (The install-box section's question 1 is this same question; its own default, a stub on our own domain, is the alternative.)

Questions 9 to 12 of section 11 come from the install-box section (7). The star-count floor, asked by the research, is answered (ruling 7).

### 6.2 Owner rulings, round 2 (2026-12-01, answers 9 to 25)

The owner answered the open questions on the live site. These rulings override the defaults of this document and the research sections where they differ; where a research section is replaced, it is marked "Superseded" in place and kept for the record.

9. **Headline.** The official tagline "Frontier AI on hardware you own" leads. Not the "0 outbound connections" line. (Answers 6.1 question 1 and section 11 question 1.)
10. **Audience.** Developers who own or will buy the hardware.
11. **Live demo.** Stays lower on the page, behind the link; no "your turn" in the first screen. (Narrows front-page change 2 of section 8.)
12. **Length.** Keep the long single page.
13. **Install.** The front page has one Install button; clicking it opens the docs install page. The button replaces the command on the front page: no command, no Copy there, no second button beside it. (Supersedes the tabbed install box of section 7 on the front page.)
14. **Docs install page.** One page with one section per system (not a picker, not separate pages): the node on DGX Spark and compatible machines; the client and desktop app on Linux, macOS and Windows; the Windows and Mac nodes as "Coming in 0.9.10". Each section has its command with Copy, the trust line, what happens next and the first command.
15. **Install address.** Keep the GitHub release link; no short address. (Answers 6.1 question 8 and the install-box question 1.)
16. **Numbers.** A full benchmark section on the front page, leading with speed and task results per machine, method linked.
17. **Comparison.** A sourced table on the front page, Claude Code and Codex named.
18. **Menu bar.** Benchmarks and Community are added beside Features, Platforms, Resources and Docs. Benchmarks links to the front page's benchmark section (the docs benchmark page until that section exists); Community links to the repository (issues; Discussions when enabled; no Discord until 1.0).
19. **Logos of AMD, Apple, Windows, Signal and JetBrains.** The owner states that they hold these permissions too, in addition to the eight makers (ruling 3): use them now, each from its official brand page, source recorded. A logo slot renders only when its official file and hash are in `website/assets/brands/`; a brand page that blocks automated download or sits behind a sign-in is not used by a build job. (Answers 6.1 questions 4 and 5 as the owner's statement.)
20. **Language.** The visitor's browser language when the site has it, English otherwise, without any request to another party; the switcher stays in the menu.
21. **Theme.** Dark by default, with the switch (site and docs).
22. **Quotes.** A quotes section appears once three real quotes approved by the owner exist; never before, never invented.
23. **Trust line.** Every page of the site and the docs shows one line, "No telemetry, no cookies", linked to the page that says how to check it (docs: Privacy and security, "This website"). The other trust lines are not required on every page.
    **SUPERSEDED 2026-12-01 (owner, Q2):** the line reads "Ragon sends nothing" (no "no cookies") and links to the privacy page, which has two sections, "What Ragon sends: nothing" and "What this website sets" (the planned Reddit and Google advertising cookies, how to opt out, Do Not Track and Global Privacy Control). The advertising cookies of 2026-11-24 win. See section 12.
24. **Cost.** Only in the FAQ; no cost line near the top.
25. **Order.** The tabbed command box (step 3) finished as briefed; a follow-up replaces the front-page box with the Install button and moves the per-system commands to the docs install page (step 12 of section 10).

## 7. The install box

Status: proposal (2026-12-01). Research behind it: `scratch/reports/research-install-box.md` (23 front pages, 6 mock-ups) and `scratch/reports/research-install-box-viral.md` (the install moment of 16 tools, evidence, measurement). Nothing on the live page changes with this section. The owner rulings of 2026-12-01 (6.0) are applied to every wording below.

> **Superseded in part (6.2 rulings 13, 14, 25).** The tabbed command box on the front page is replaced by one Install button that opens the docs install page; the per-system commands, the trust line, what happens next and the first command now live on that page. The research below (faults, what others do, evidence, trust-line claim checks, measuring without telemetry) stays valid; the "Design" part describes the box that step 3 built and step 12 replaced. The lede line "No cloud account, no bill per use" is superseded by ruling 24 (cost only in the FAQ).

### Why this box decides the page

The install command is the one part of the page a visitor uses, and it is the product's only conversion. Developers copy code blocks more than ten times as often as the text around them (Stack Overflow, 2021). So the box has four jobs: be readable, say what happens next, earn trust for a script piped into a shell, and give the visitor something worth passing on.

### Faults in the box today, each with its fix

| # | Fault (seen in the live page's markup and headless renders, 2026-11-30/12-01) | Fix |
|---|---|---|
| 1 | The command is cut off ("curl -fsSL https://github.com/dream…") in a one-line scroller at 1440 and 390 px. A visitor cannot read what they will pipe to a shell. 19 of the other 20 command pages we swept show it whole at 1440. | The command wraps (`white-space: pre-wrap`, break after `/`), never scrolls, on every width. A shorter address (below) cuts the length too. |
| 2 | "Runs on every GB10" is wrong as a headline: the client installs on Linux (arm64, x86-64), macOS (Apple silicon, Intel) and Windows (arm64, x64); only the node needs a DGX Spark. It sits beside a placeholder icon. | A system strip with the real logos of Linux, macOS, Windows and NVIDIA DGX Spark, taken from the platforms table of this spec (owner rule: real logos, never placeholders). A platform without a release stays in the strip with its logo and is marked "Coming in 0.9.10" (owner ruling 5), never shown as available. The node strip reads "DGX Spark and compatible machines" followed by the maker logos (owner ruling 6; the logo rules are in section 4). |
| 3 | Nothing says what happens after the command: size, sudo, time, the first thing to run. | A three-step "what happens" row under the button; the time appears only once it has been measured on a reference machine. |
| 4 | No trust line for `curl … \| bash`. | One line of facts that are true today (list below), each linked. |
| 5 | The button says "Copy" and nothing follows it. | "Copy install command"; after the write succeeds: "Copied. Paste it into a terminal and press Enter." If the clipboard is refused, the command is selected and the text says "Press Ctrl+C". |
| 6 | "No account" meets a sign-in step at first start (the first account on a node is its admin). | Say "No cloud account" in the box; the local sign-in is explained in the what-happens row. (Owner question 10.) |

### What others do at the install moment (16 tools)

Front-page facts are from our 2026-11-30 sweep; script facts are from the install scripts fetched on 2026-12-01 (read-only). Patterns only; no text or artwork copied.

| Tool | Box pattern | After install: the script's last words | Time to first result stated |
|---|---|---|---|
| bun | tabs macOS+Linux / Windows; "Copied — now paste it in a terminal"; "View install script" link | "To get started, run: bun --help" | no |
| deno | install page per system | "Deno was installed successfully … Run 'deno --help' to get started" | no |
| uv | tabs macOS+Linux / Windows; wget variant; version pinning | the script verifies a sha256 of what it downloads | no |
| rustup | auto-detected system ("You appear to be running Unix"); flags `--proto '=https' --tlsv1.2` in the command | interactive menu that pauses before it changes anything | no |
| Homebrew | one command, says where it runs (macOS, Linux, WSL) | "explains what it will do and then pauses" | no |
| mise | Copy with a Ctrl/Cmd+C fallback; example output "installed 2 tools in 6.2s" beside it; a 1:22 demo | "run `mise doctor` to verify" | yes, in the example |
| atuin | the product's live search view beside the command | asks about sync at the end | no |
| k3s | one command, then the next command | comment "takes ~30 seconds" | yes |
| Tailscale | one command | "Installation complete! Log in … by running: tailscale up" | no |
| Claude Code | install page per system | checks a manifest checksum; "✅ Installation complete!" | no |
| OpenCode | tabs curl / brew / npm / bun / pnpm | an ASCII banner, then "cd <project>" and "opencode" with a comment on each | no |
| Ollama | tabs macOS / Linux / Windows; "Copy prompt" to have your coding agent install it | "Install complete. Run "ollama"…"; names the API address | no |
| pnpm | tabs Windows / Docker / curl / wget; "No Node.js required" | checksum logic in the script | no |
| chezmoi | per-distro list; a "Verify your download" section | "installed <path>" | no |
| Zed | one command | "To run Zed now, '~/.local/bin/zed'" | no |
| Node.js | auto-detected ("for Linux using nvm"); a verify link | n/a | no |

What it shows:
- Only two of 16 state a time (k3s, mise). Nobody states "N seconds to your first answer". That is open ground, but only if we measure it.
- Tabs or auto-detection appear on 8 of the 16 (bun, uv, rustup, pnpm, Ollama, OpenCode, Node.js, Homebrew's text). Ours has none.
- A visible "view script" or "verify" link: bun, chezmoi, Node.js. Ours has none, though SHA256SUMS and its signature ship with every release.
- The closing words are one line that names the first command. OpenCode adds a banner that works as a screenshot. Starship ends with "follow the steps for your shell": an extra step, which we avoid.
- Ours is the only one of the 23 command pages whose address is a github.com release path. All others use a short host of their own (bun.sh/install, mise.run, get.k3s.io, sh.rustup.rs …).

### What makes an install box shared: evidence and its strength

| Claim | Evidence | Strength |
|---|---|---|
| People share a self-measured number | llama.cpp threads on M-series (98 comments) and on DGX Spark (32 comments, 119 replies) are full of posted tok/s | Medium: activity, not conversion |
| A launch post lifts stars | Hacker News: median 74 to 138 stars in 3 days (arXiv 1908.04219); AI tools +121 in 24 h (arXiv 2511.04453) | Medium-strong, for HN, not for the box |
| The command block is the used part | 10x copy rate (Stack Overflow, 2021) | Strong, but about Q&A pages |
| A short command is easier to pass on | Project authors say so (a short-install-router project states it was built out of frustration with long commands); all other pages use short hosts | Weak: anecdote and convention |
| A stated "N seconds" is shared | None found. Two pages state a time, none tested it | None; treat as a hypothesis |
| A one-screen recording beside the box lifts installs | None found for developer tools (our earlier sweep found no demo-first versus install-first test) | None |
| A screenshot-able end-of-install screen is shared | Neofetch's stated purpose was screenshots; OpenCode prints a banner; no measured effect | Weak |
| A share line after success | No developer-tool test found | None |

Honest summary: no source we found measures "the install line was the shared thing". The recommendation therefore rests on removing observed faults (strong) and on making a shareable moment cheap to build (weak evidence, low cost). Every "viral" element is measured after launch, not assumed.

### Trust line: each claim checked against the repository (2026-12-01)

- "Signed releases": install.sh checks an Ed25519 signature on SHA256SUMS (install.sh lines 66-67, 420-460) and refuses an unsigned release; the v0.9.9 release carries SHA256SUMS and SHA256SUMS.sig. True.
- "Every download checked": binaries, the desktop installers and the wheel are checked against SHA256SUMS (install.sh header, lines 441-446, 491, 501; one exception prints a warning when a release has no SUMS, line 732). True for signed releases.
- "Read the script": install.sh and install.ps1 are release assets, so the link points at the release asset. True.
- "No account to install": true; the local sign-in at first start is separate (fault 6).
- "No telemetry": README says none; the privacy page and `audit egress` back it. True. The wording on the page must match the privacy page.
- "Prints each sudo command before running it": README states it. Verify with a run on a clean DGX Spark before the page says it.
- "Undo": `ragon uninstall` removes the client only; node removal is not documented. Do not write "easy to undo" until it is.

### Design

Parts, top to bottom:
1. Lede, one line: "Ragon runs AI on your own machine. No cloud account, no bill per use."
2. System tabs with real logos: Linux, macOS, Windows, preselected from the visitor's system (navigator.userAgentData, then userAgent; Linux when unknown; without script, all three show stacked). Where node and client differ, a second switch: "On a DGX Spark (node)" / "On this computer (client)". A node on macOS or Windows reads "Coming in 0.9.10".
3. The command for that tab (Linux and macOS: the curl line; Windows: the `irm … | iex` line), in a wrapping block, never cut off.
4. Button "Copy install command" and the line that follows the copy.
5. What happens, three steps: "1 Asks for your sudo password once (DGX Spark). 2 Downloads the model, about 20 GB. 3 Run `ragon` in a project." The time is added after measurement.
6. Trust line with links (Signed releases · Read the script · Checksums · No cloud account · No telemetry).
7. "Live demo" link, and "No DGX Spark? Follow releases" (the releases Atom feed, no account).

**A shorter address.** We own dreamference.ai and the site is served by GitHub Pages. `ragon.dreamference.ai/install` returns 404 today. Pages can serve a static file named `install` and one named `install.ps1`, giving `curl -fsSL ragon.dreamference.ai/install | bash` (49 characters against 83) and `irm ragon.dreamference.ai/install.ps1 | iex`. The file would be a small stub that fetches the release's install.sh (the real script keeps verifying the signature), so it cannot drift. The owner decides (question 8, the same question as the short install link, section 6 item 8): it adds our own domain to the trust path, and a hijacked domain would then serve the script. Until decided the box keeps the github.com path, wrapped.

**The terminal's last line.** Today install.sh ends "🎉 Done. `ragon` is the terminal agent here, and `ragon` on your other computers finds this node." Proposed: one closing line that names the first command and repeats the promise, for example "Ragon is ready. No account, no telemetry. First run:  cd your-project && ragon". A speed-card line ("ragon card") is added only when that command ships (decision 1643, planned for 0.9.11: "coming in 0.9.11").

**Three variants, ranked**
1. Recommended: detected tabs + wrapped command + what-happens row + trust line. Fixes faults 1-6, uses only facts that are true today, about a day of work.
2. Variant 1 plus a short recorded terminal session beside the box (about 20 s, real, from a DGX Spark), shown with the measured time. Build after variant 1 once the time is measured.
3. Variant 1 plus a "does it fit my machine" check and a "Copy prompt" for a coding agent. Needs fit.sh from 0.9.11; the prompt route needs its own trust review.

**Recommended box as live markup** (the site's tokens; no image; logos are the real ones from the platforms table, inlined as SVG where that table allows):

```html
<section class="install" aria-labelledby="install-h">
  <h2 id="install-h">Ragon runs AI on your own machine. <span>No cloud account, no bill per use.</span></h2>
  <div class="install-tabs" role="tablist" aria-label="Your system">
    <button role="tab" aria-selected="true"  data-os="linux">  <svg aria-hidden="true"><!-- Linux logo --></svg>Linux</button>
    <button role="tab" aria-selected="false" data-os="macos">  <svg aria-hidden="true"><!-- Apple logo --></svg>macOS</button>
    <button role="tab" aria-selected="false" data-os="windows"><svg aria-hidden="true"><!-- Windows logo --></svg>Windows</button>
  </div>
  <p class="install-role">On a DGX Spark this installs the node: model and server, about 20 GB. On any other computer it installs the client, which finds your node.</p>
  <pre class="install-cmd" id="cmd-linux"><code>curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash</code></pre>
  <button class="install-copy" data-copy-target="#cmd-linux">Copy install command</button>
  <p class="install-after" role="status" aria-live="polite" hidden>Copied. Paste it into a terminal and press Enter.</p>
  <ol class="install-steps">
    <li>Asks for your sudo password once.</li>
    <li>Downloads the model, about 20 GB.</li>
    <li>Run <code>ragon</code> in a project.</li>
  </ol>
  <p class="install-trust">
    <a href="https://github.com/dreamference/ragon/releases/latest/download/SHA256SUMS.sig">Signed releases</a> ·
    <a href="https://github.com/dreamference/ragon/releases/latest/download/install.sh">Read the script</a> ·
    <a href="https://github.com/dreamference/ragon/releases/latest">Checksums</a> ·
    No cloud account · <a href="/docs/reference/privacy/">No telemetry</a>
  </p>
</section>
<style>
.install { max-width: 40rem; color: var(--color-ink); }
.install-tabs { display: flex; gap: 4px; border-bottom: 1px solid var(--color-line); }
.install-tabs button { display: inline-flex; gap: 8px; align-items: center; min-height: 44px; padding: 0 14px;
  background: none; border: 0; color: var(--color-ink-soft); font: inherit; }
.install-tabs button svg { width: 18px; height: 18px; fill: currentColor; }
.install-tabs button[aria-selected="true"] { color: var(--color-ink); box-shadow: inset 0 -2px 0 var(--color-accent); }
.install-cmd { margin: 12px 0; padding: 14px 16px; background: var(--color-code-bg); color: var(--color-code-ink);
  border: 1px solid var(--color-line); border-radius: 8px; white-space: pre-wrap; overflow-wrap: anywhere; }
.install-copy { min-height: 44px; padding: 0 23px; border: 0; border-radius: 8px; font-weight: 600;
  background: var(--color-accent); color: #141414; }
.install-steps, .install-trust, .install-role, .install-after { color: var(--color-ink-soft); }
@media (max-width: 480px) { .install-copy { width: 100%; } }
</style>
```
(The tabs' script, the system detection and the copy handler extend `copy.js`; they are build work, not part of this proposal.)

### Measuring with no telemetry, ever

- Release download counts by asset (`gh api repos/dreamference/ragon/releases`, field `download_count`). The `install.sh` and `install.ps1` counts are installs started from the box; the dmg, exe and deb counts show the desktop route. Compare per release.
- The repository's traffic page (clones, views, referrers and popular paths; the API works with push access today, e.g. 8,961 clones in the last 14 days). GitHub keeps 14 days only, so a daily job stores the numbers in a file in the repository.
- Stars over time (a daily count), read together with the 6M-fake-star caveat.
- Issues opened by people on their first day: an "install" label and a field in the issue form for the installer version. First-hour timing is not observable without telemetry, so the form asks "how long did the install take".
- Before/after, not split: change the box once, compare the two weeks either side. The Pages site has no analytics and gets none.

### Questions for the owner (default in brackets; kept as questions 8 to 12 in section 11)

8. Serve a short install address from our own domain (`ragon.dreamference.ai/install`)? [Yes: a stub that fetches the release's install.sh; the script still verifies the signature]
9. May the box state "about 20 GB" and, later, a measured time? [Yes for the size now; time only after a measured run on a reference DGX Spark and client]
10. Say "No cloud account" in place of "No account", given the local sign-in at first start? [Yes]
11. Change install.sh's last line to name the first command? [Yes; one line, no new claim]
12. Add node-removal documentation before the page says "easy to undo"? [Yes: the page leaves "undo" out until it exists]

The star count in the install area and the menu bar is specified in section 8 (change 3). The measuring list above and the counters of section 9 (idea 4) use the same public numbers and the same build step.

## 8. Three critical changes to the front page

Question: which three changes to https://ragon.dreamference.ai/ would most raise the chance that a visitor tells someone else? Method: the live page read on 2026-12-01 in a headless browser at 1280 px and 390 px width (markup, text and the first screen), set against fifteen launches of the last twelve months that spread among developers, taken from the public Hacker News search (Show HN posts since 2025-12-01 with more than 300 points) and read from their own pages and READMEs. Evidence is public numbers only (points, stars, downloads); nothing was posted, voted or submitted. Owner rulings of 2026-12-01 (6.0) are applied to every wording below. Our own numbers today: 41 stars, about 3,300 release downloads.

### What spreading launches do (patterns, with evidence)

| Launch (Show HN points; stars where read) | First screen | Ten-second action | The shareable unit |
|---|---|---|---|
| [TurboFieldfare](https://github.com/drumih/turbo-fieldfare), 919 pts, 7.5k stars in 2 weeks | "Gemma 4 26B-A4B inference in about 2 GB of RAM", an app picture, a "Memory got expensive" story line | Quick start, a "contribute your numbers" page | one number in the title |
| [witr](https://pranshuparmar.github.io/witr/), 526 pts, 23.5k stars | "Why is this running?" | a simulated terminal playground, "Your turn: investigate what is on the port" | the question as a name, the playground link |
| [Needle 3](https://cactuscompute.com/needle) (earlier Needle: 776 pts) | "8-29 MB ... beats models 10x its size", then stars and downloads as numbers | "Try it in your browser" (runs locally in the page) | the size number |
| [WhatCable](https://whatcable.uk), 566 pts, 9.5k stars | "Know what your USB-C cable can really do" | one free download | one plain-language answer per cable |
| [Micasa](https://micasa.dev), 657 pts | an ASCII house, "Home maintenance, from the terminal", then four questions a visitor already asks | Install | the questions |
| [Ghost Pepper](https://github.com/matthartman/ghost-pepper), 467 pts | "100% private on-device ... no data leaves your machine" and a Download for Mac button | one download | the privacy claim in four words |
| [Semble](https://github.com/MinishLab/semble), 445 pts, 6.5k stars | "Uses ~99% fewer tokens than grep+read" under the logo | pip install | a measured claim with a method |
| [Isometric NYC](https://cannoneyed.com/isometric-nyc/), 1,325 pts | the thing itself fills the screen | pan and zoom | a screenshot of any spot |
| [Tiny SFO](https://tinysfo.com/), 620 pts | a live model, a one-line explanation | explore | a live view people post |
| [Bento](https://bento.page/slides/), 1,033 pts | the product is its own demonstration | open the file | the file |
| [KittenTTS](https://github.com/KittenML/KittenTTS), 561 pts, 17k stars | "smallest less than 25 MB", a Hugging Face demo badge | hear it | the size |
| [Beacon](https://beacon.sh) (top of Product Hunt, November 2026) | one sentence, a "Copy setup prompt" button beside a visible star count (3.6K) | copy one prompt | the count |
| [Sweep next-edit 1.5B](https://huggingface.co/sweepai/sweep-next-edit-1.5B), 534 pts; [Forge](https://github.com/antoinezambelli/forge), 687 pts ("53% to 99%") | a number in the title (title read only) | n/a | the number |

Three things repeat. (1) The claim is one concrete number or one named question, never an adjective ("2 GB", "25 MB", "99% fewer tokens", "why is this running?"). (2) The visitor does something with the thing in ten seconds, and it is the real thing or an honest simulation of it, with no machine of their own needed (witr, Needle, Isometric NYC, Tiny SFO). (3) What gets shared is one object with its own link: a number, a view, a file. Weaker evidence: Hacker News ranking depends on timing and luck, and a front-page post is reported to bring 5,000 to 30,000 visitors in a day; we cannot say how much of the spread each pattern caused.

### Where our page fails against them, in order

- **Menu bar**: Features, Platforms and Resources hold about 30 entries; 19 languages sit in the same bar. Nothing here is a claim.
- **First screen** (1280 px): the headline "Frontier AI on hardware you own." is an adjective claim; no other launch above opens that way, and "frontier" is a statement we cannot back with a number on that screen. "Ragon runs AI on your own machine. No account, no bill per use." is true but is what every local tool says. "Runs on every GB10" tells a visitor without that machine that the page is not for them. The install line is cut off at the edge on both desktop and phone (the visitor cannot read the command they are asked to copy), and at both widths the page scrolls sideways. On a phone the first screen holds no product at all. The eight maker names are grey text, not logos.
- **Live demo**: the strongest element and the only one a visitor can act on, but it starts below the fold on a phone, plays on its own, and says it "uses sample responses" only in small text at its foot. The only action offered is Approve or Reject on a patch the visitor has not asked for.
- **Feature sections** (Fast, Nothing leaves the machine, Night Shift, Web search, Code index, Desktop app): each is a small, truthful terminal picture, but none states one number. "4 active agents" and "42.2 tok/s" are there, as sample captions, not as a claim.
- **"5 ways to use Ragon"** repeats the desktop, web, terminal and phone views already shown above; the page says the same things twice.
- **Install on your platform**: the install command now appears three times (hero, platform section, footer band).
- **"Your code stays on your desk"** (0 phone-home connections, 262K tokens of context, $0 per token): this is the page's one checkable claim and the best candidate for the headline. It is eleven screens down, after the FAQ's neighbour sections.
- **Proof and development share**: honest numbers, but with no link to copy, no card, and no way to show one to another person.
- **FAQ, comparison, footer**: sourced and good; the comparison names Ollama, LM Studio and llama.cpp, which a visitor already knows, and is the only place the page says what we are compared with.
- **Sharing**: one social picture for the whole site (assets/og/main.png), one description line. No section has its own address a person could post. The star count is not yet on the GitHub button or on the menu bar's Star button (owner ruling 4; the build step is in change 3).

### The three changes

**1. Lead with the one claim a visitor can check: "0 connections", with the check beside it (cost S). The headline words are an open owner question (question 1 in section 11); the layout change is independent of the words.**
- Pattern and evidence: TurboFieldfare, Semble, Needle, KittenTTS, Ghost Pepper and Forge all open with one number or one privacy sentence, and the number sits where the title is. Ghost Pepper (467 points, 3.2k stars) opens with "100% private ... no data leaves your machine", which is the same promise as ours, in the first line.
- What changes (if the owner picks this headline): the headline becomes the claim: "Your code never leaves your machine. Check it: 0 outbound connections." with the line `ragon-admin audit egress` and its real output ("Egress audit: pass, Network destinations: none") drawn as live markup on the first screen in the site's look (the audit view already exists further down and moves up). The sub-line keeps "no account, no bill per use". "Frontier AI" leaves the headline (it is an adjective we cannot measure; it may stay as a lower line if the owner wants it). The install line gets a full-width row so it is never cut (the install box itself is section 7). The section "Your code stays on your desk" is deleted from the lower page, since the first screen now holds it.
- Cost: S. One page, no new data.
- Must not break: the zero is true only where the audit says so; the markup must be the real command's real output format (the page says sample if it is simulated); no telemetry, no third-party request; "DGX Spark" wording; maker logos (rulings 5 to 8).
- Seen working: stars gained in the 7 days after it goes live compared with the 7 before (public API), downloads of install.sh from the Releases page, and whether anyone quotes the line (a GitHub search of the exact words).

**2. Make the live demo a "your turn" the visitor performs in ten seconds, on any machine (cost M).**
- Pattern and evidence: witr's playground opens on an error and says "Your turn" (526 points, 23.5k stars, a page of its own that people link); Needle 3 puts "Try it in your browser" first; Isometric NYC and Tiny SFO are the product on the first screen.
- What changes: the demo moves to sit directly under the claim and fills the first screen on a phone; it stops auto-playing and opens on one invitation: "Your turn: the parser test fails. Ask Ragon to fix it." with one button that types the request, then shows the diff, then "Approve" in the visitor's hands; the result is a three-line summary. The line "Sample responses, nothing is sent anywhere" moves above the demo in plain words. The demo gets its own address (`#demo`) so it can be linked. Everything stays live markup in the site's look, with no video or image.
- Cost: M. The demo script already exists; the change is order, autoplay and one step.
- Must not break: the scripted run must keep saying it is a sample; no request leaves the page; the site stays readable without script (the existing static state).
- Seen working: the same weekly stars and downloads, and the number of visits to the page's `#demo` link in the public Pages traffic is NOT available without telemetry, so use stars and issue or discussion posts that quote it.

**3. Give each proof its own address and its own card, built at build time (cost M).**
- Pattern and evidence: what travelled in the launches above was a single object: a number (2 GB, 25 MB, 99%), a view (Tiny SFO), a file (Bento). Beacon's visible star count and Needle's downloads-and-stars row turn the page into a number a visitor can screenshot. Our page has one social picture for everything.
- What changes: every figure on the page (0 connections, 262K tokens of context, 4 agents at once, the development-share week, the star count) becomes a small card with a stable `#anchor`, a "Copy link" control and its own social picture, generated at build time by the docs workflow from the same live markup (the same step that will put the star count in at build time). Pasting `…/#zero-connections` into a chat then shows that card. The star count goes into the GitHub button beside the version badge and into the menu bar's Star button: the number is written into the page at build time by the docs workflow (rebuilt on every release and refreshed daily), so the visitor's browser makes no request to another party. It is shown from the first star with no floor (owner ruling 7), in the 1.2k style above 999. The menu bar also sheds the 19-language list into a single "Language" control, and the "5 ways" section is merged into the features above it (the second copy goes), so the page is shorter and every card sits near the top.
- Cost: M, with a build step for the pictures.
- Must not break: each card carries its source and date ("where each comes from"); pictures are produced from numbers the build reads from files in the repository, never typed by hand; no third-party image service, no request from the page; no benchmark figures beyond those already published.
- Seen working: public weekly stars, release downloads, and a GitHub or web search for the card addresses; nothing is counted on the page.

### Considered and rejected
- A demo video or GIF: the site's rules say live markup, not images, and a recording cannot show "your turn".
- A Product Hunt or Show HN launch as a page change: it is a posting action for the owner, not something the page does; the page's job is to make that post land.
- Testimonials or user quotes: we have none to quote, and inventing them breaks truth.
- A chart of speed or benchmark comparisons as the lead: the rule against benchmark figures on this page stands, and the privacy claim is the one we can prove on the visitor's own terms.
- More languages or a bigger comparison table: 19 languages and a sourced table exist; neither is what the evidence shows spreading.
- A Discord or community badge: the evidence shows no link to adoption here, and it would add a request to another party.
- A free hosted try-out of the model: it breaks "nothing leaves the machine".

### Order of work
Change 1 first (S, goes live alone through the deploy checks), then 2, then 3 with the build step for the star count. Open question for the owner: the headline (question 1 in section 11), which also decides whether "Frontier AI" stays anywhere on the page. This research's own default is the second line of the hero, not the headline. The routine parts of this order (the wording, the star count) are done on the cheapest model (owner ruling 8); the order as a whole is section 10.

## 9. Lessons from this year's most viral AI projects

The owner rulings of 2026-12-01 (6.0) apply to every wording below. Ideas that repeat a proposal of an earlier section point to it and add only what is new. Source and method: public data read on 2026-12-01 (GitHub repository API for stars, forks, open issues, creation date and release downloads; the star-history chart for the shape of growth; the Hacker News search API for front-page stories; each project's README, site and docs read as a visitor, nothing posted, starred or submitted). Projects are chosen by measured 2026 growth among those a developer installs and runs. Patterns are described, nothing is copied. The numbers are public and change daily.

### The projects

| Project | Stars | Forks | Open issues | Created | Gained in 2026 | HN stories (best score) | First-screen pattern |
|---|---:|---:|---:|---|---|---|---|
| [openclaw/openclaw](https://github.com/openclaw/openclaw) | 395,500 | 83,046 | 9,541 | 2025-11-24 | about 394,000 (chart read; steepest week about 35,500 starting 2026-01-30) | 38 (219) | one-line outcome, banner, install line for three OS under the title |
| [NousResearch/hermes-agent](https://github.com/NousResearch/hermes-agent) | 267,424 | 60,840 | 54,149 | 2025-07-22 | not measurable (no chart data) | 8 (8) | one bold claim, 7-row table, install block, 7 translated READMEs |
| [ultraworkers/claw-code](https://github.com/ultraworkers/claw-code) | 194,685 | 106,973 | 5 | 2026-03-31 | 194,685 | 1 (1) | links to sibling projects; fork count and issue count look unlike the others, so we treat its stars as unreliable |
| [stablyai/orca](https://github.com/stablyai/orca) | 148,666 | 9,520 | 10,155 | 2026-03-17 | 148,666 | 1 (21) | tagline, one download link, big hero picture, platform badge, downloads badge |
| [Graphify-Labs/graphify](https://github.com/Graphify-Labs/graphify) | 155,691 | 14,986 | 1,781 | 2026-04-03 | 155,691 | 6 (3) | one-line promise, three honest bullets (what runs locally, how each edge is labelled) |
| [paperclipai/paperclip](https://github.com/paperclipai/paperclip) | 118,607 | 19,757 | 6,796 | 2026-03-02 | 118,607 | 5 (6) | a one-sentence contrast with a known project, rank badge, demo video, quickstart |
| [nexu-io/open-design](https://github.com/nexu-io/open-design) | 110,520 | 12,462 | 1,495 | 2026-04-28 | 110,520 | 2 (232) | wide hero, tour of core pages, milestone banner |
| [odysseus-dev/odysseus](https://github.com/odysseus-dev/odysseus) | 96,112 | 2,067 | 1,636 | 2026-05-31 | 96,112 | 0 | one screenshot, copy-paste quick start, packaging-status badge |
| [cheaper-inference/OmniRoute](https://github.com/cheaper-inference/OmniRoute) | 91,571 | 14,339 | 1,076 | 2026-02-13 | 91,571 | 0 | a counted headline number with a "how we count" link |
| [rtk-ai/rtk](https://github.com/rtk-ai/rtk) | 88,394 | 5,697 | 1,720 | 2026-01-22 | 88,394 | 15 (18) | a measured claim in the tagline, install-and-forget block |
| [pingdotgg/t3code](https://github.com/pingdotgg/t3code) | 85,688 | 14,975 | 3,984 | 2026-02-08 | 85,688 | 3 (6) | download, iOS, Android and web links in the first row; "what you get" list of seven bold-led lines |
| [open-webui/open-webui](https://github.com/open-webui/open-webui) | 160,094 | n/a | n/a | 2023-10-06 | about 43,500 (chart read) | n/a | 15 translated READMEs, nine badges |
| [google-gemini/gemini-cli](https://github.com/google-gemini/gemini-cli) | 109,615 | n/a | n/a | 2025-04-17 | about 23,900 (chart read) | n/a | one install line, docs link |

How to read it: stars tell reach, not use. Forks, open issues, release downloads and stories on Hacker News tell more. Only two projects here have a Hacker News story above 200 points (and the star-history chart of the fastest one rises over weeks, not on one day), so most growth came through social channels and trending lists, not from one launch day. Our own numbers on the same day: 41 stars, 0 forks, 11 open issues, about 3,300 release downloads.

What the sites do in the first screen, in short: most put one outcome sentence, the install or download action and one product picture in the first screen; the install reaches a first result in one to three steps; five of the six project sites we fetched serve a machine-readable index (`/llms.txt`) and a sitemap; most keep a translated README or docs switcher; three show live counters (stars, release downloads, rank) in the badge row.

### The 10 ideas, ranked by expected effect

Each idea fits the site rules already decided (look follows the reference site; docs organisation follows the docs reference; pictures are live product views, small line icons and real logos; no text placeholders). Measures are public numbers only: stars, forks, release downloads, open issues, the docs search of the code host. We have no telemetry and never will.

1. **Install above everything else, per platform.** (Same direction as section 7; this adds the README order.) Pattern: the install block is within the first screen, one copy-paste line per system, with the requirement in one sentence ([openclaw](https://github.com/openclaw/openclaw), [hermes-agent](https://github.com/NousResearch/hermes-agent), [orca](https://github.com/stablyai/orca)). Change: README: move the RBRB benchmark section below the install block (today the install starts after it). Front page: keep the one-liner in the hero (done) and add the line for each client system, with "Coming in 0.9.10" for the Windows and Mac nodes. The install box itself is section 7. Docs: the quick start page repeats the same block. Effort S. Measure: weekly release downloads of the installer and of the desktop app, and the count of open issues tagged install.
2. **A live first-screen product view in the README too.** Pattern: a wide hero picture right under the tagline ([orca](https://github.com/stablyai/orca), [t3code](https://github.com/pingdotgg/t3code), [open-design](https://github.com/nexu-io/open-design)). Change: README: one hero picture under the headline, a script-made screenshot of our live product views (the rule allows a bitmap only here), regenerated at each release, never a video or GIF; the same image as the social preview card. Effort M. Measure: weekly star gain in the four weeks after the change against the four weeks before (visit counts are not public).
3. **Every number carries its method and a command to check it.** (Joins change 3 of section 8: each figure gets its own address and card; this idea adds the "check it yourself" command and the source line.) Pattern: the headline figure has a "how we count" link and says what it leaves out ([OmniRoute](https://github.com/cheaper-inference/OmniRoute), [rtk](https://github.com/rtk-ai/rtk), [graphify](https://github.com/Graphify-Labs/graphify) labelling which edges were read and which inferred). Change: the three proof numbers in our README (0 phone-home connections, $0 per token, 262K context) each get a one-line "check it yourself" command (`audit egress` for the first) and a link to the proof page row. No figure without its source; a figure we cannot back is left out. Effort S. Measure: open issues that dispute a number (target zero), forks and stars from the proof page.
4. **Live public counters instead of logos and quotes.** Pattern: stars, release downloads and a star-history rank badge in the badge row ([orca](https://github.com/stablyai/orca), [paperclip](https://github.com/paperclipai/paperclip)). Change: add a downloads badge (summed over releases) and a latest-release badge next to the telemetry badge; on the front page show the same counters in text (stars, downloads, releases) read at build time, the star count also in the GitHub button and the menu bar's Star button, shown from the first star, with no request from the visitor's browser (owner rulings 4 and 7; the build step is in section 8, change 3); no customer logos, quotes or avatars until real and approved. Effort S. Measure: the counters themselves, tracked weekly by us in a public file.
5. **A platform and requirement matrix that is honest about status.** Pattern: platform badge in the first row and one list of supported agents, systems and clients ([orca](https://github.com/stablyai/orca), [t3code](https://github.com/pingdotgg/t3code)). Change: one table (node: DGX Spark; clients: Linux, Mac, Windows 11 preview, phone messenger) with columns "released in", "needs", "one-line install"; unreleased cells read "Coming in 0.9.10" and carry the real logo (owner ruling 5). This is the same table as sections 1 and 3 of this spec; the data file is the one named in section 5, step 1. The same table in README, front page and the docs platforms page, generated from one data file. Effort M. Measure: open issues asking "does it run on X" (fewer), downloads per platform asset.
6. **A docs landing that sells the quick start.** Pattern: each docs section as a card with its purpose in one line and its page count, search on the key press, a quick start that ends in a first result ([paperclip docs](https://docs.paperclip.ing), [openclaw docs](https://docs.openclaw.ai/start/getting-started), [hermes docs](https://hermes-agent.nousresearch.com/docs/)). Change: docs home gets section cards with page counts and a "first answer in N steps" line; quick start ends with a visible result and the next three pages. Follows the docs reference organisation. Effort M. Measure: open issues labelled docs or question, per release.
7. **Machine-readable site: `/llms.txt`, per-page Markdown, a complete sitemap.** Pattern: five of the six project sites we checked serve `/llms.txt` and a sitemap ([openclaw](https://openclaw.ai), [orca](https://orca.dev), [t3](https://t3.codes)); ours returns 404 for `/llms.txt` today. Change: generate `/llms.txt` and a Markdown copy of each docs page at build time, and add a "copy page" control to each docs page. Effort S. Measure: stars and downloads only indirectly; the direct public check is the file being present and the page count it lists.
8. **A language switcher in the README, not only on the site.** Pattern: one line of translated README links under the badges ([hermes-agent](https://github.com/NousResearch/hermes-agent), [open-webui](https://github.com/open-webui/open-webui), [orca](https://github.com/stablyai/orca)). Change: our docs already ship nineteen languages; add the README language line pointing at each language's front page of the docs, and one README translation for the three largest. Effort S. Measure: stars and issues written in those languages.
9. **A sourced compare page and a "what we delete or lose" note.** Pattern: a compare page in the docs navigation ([hermes docs](https://hermes-agent.nousresearch.com/docs/), [openclaw docs](https://docs.openclaw.ai/start/getting-started)) and an admission of what was removed because it did not help. Change: extend our Ollama compare page with one for cloud coding agents (cost per month, where the code goes, what works offline), every cell sourced; a "what we dropped" paragraph in the roadmap. Effort M. Measure: referrals are not available; use stars after publication and issues quoting the page.
10. **One quotable line, one place to share it.** (The line itself is the headline question of section 11, question 1.) Pattern: a sentence people repeat: a contrast with a known project ([paperclip](https://github.com/paperclipai/paperclip)), a joke-sized promise, or a "start here, approve there" flow ([t3code](https://github.com/pingdotgg/t3code)). Change: one sentence for the README subtitle, front-page headline support text and social card (for example the no-cloud, no-bill, no-telemetry triple already in the README) and a "Spread the word" block that links to the card; keep every claim one we can back. Effort S. Measure: forks and stars in the week after each release against the average.

### What not to copy

Fork and issue counts that look unnatural next to stars (one project above) show why proof built on stars alone is weak; we keep proof to numbers that can be reproduced by a reader. We also do not copy milestone banners that sell a paid plan, video or GIF heroes, emoji headings, or logo walls, which the site rules forbid.

## 10. Build order

Next steps after step 12 (6.2): the benchmark section (step 13, ruling 16) and the sourced comparison table naming Claude Code and Codex (step 14, ruling 17); the quotes section (step 15) waits for three approved quotes (ruling 22). Steps 6 to 8 follow rulings 9 and 11 (the tagline leads; the live demo stays lower, behind the link).

Each step goes live on its own, through the registered site gate (dry-run, rendered review, the site static check and site quality check, then the live check with the expected build). Routine parts run on the cheapest model (ruling 8). Sizes: S is under a day, M a few days, L a week or more. Nothing here is deployed by this document.

| Step | What goes live | Size | Its check |
|---|---|---|---|
| 1 | Wording fixes: "DGX Spark" instead of the chip name on the live page, README, docs and metadata (current strings are listed in Appendix A); the phrase "DGX Spark and compatible machines" | S | Text search of the built site and docs finds no chip-name-only claim; the 20 locale key sets still match; the site gate passes |
| 2 | Star count in the GitHub button and the menu bar's Star button, written at build time, from the first star | S | Built page shows the number; the page makes no request to another party (network log in headless Chrome); a daily rebuild refreshes it; 1.2k format above 999 |
| 3 | (Built; its front-page placement superseded by step 12.) Install box (section 7, variant 1): wrapping command, system tabs, what-happens row, trust line, copy text; the trust claims verified first | S to M | The command is never cut at 1440 and 390 px; copy works with and without clipboard permission; each trust link resolves; no-script state shows all three systems |
| 4 | Platform strip with logos already cleared (the eight makers under the owner's statement, Linux, macOS, Windows), with Windows and Mac nodes marked "Coming in 0.9.10" | M | Every logo slot renders a hash-matched manifest file (section 4 tests); no text placeholder; both themes; the "Coming in" state is not shown as available |
| 5 | Compatibility data file and the picker, the README hero and badges, repository description, social card (sections 1 to 3) | M to L | Build assertions of section 5 step 5; the same table in README, front page and docs; command byte equality |
| 6 | Front-page change 1 (the claim and its check on the first screen), after the owner picks the headline | S | Rendered review; the audit output shown matches the real command's format; the page says "sample" where simulated |
| 7 | Front-page change 2 (the demo as "your turn") | M | Works without script; no request leaves the page; still says it is a sample |
| 8 | Front-page change 3 (a card and address for each figure, social pictures built at build time) | M | Each card carries its source and date; numbers come from repository files; no third-party image service |
| 9 | Machine-readable site and docs (section 9, ideas 7 and 2 to 6), language line in the README | M | The file is served and lists the page count; the docs strict build passes |
| 10 | Translation of every changed string, then the long tail of Appendix A | L | All 20 locale key sets, RTL and CJK checks (section 5 step 4) |
| 11 | Promote a "Coming in 0.9.10" row to available when 0.9.10 ships | S | Release facts re-verified immediately before, all status-bearing surfaces in one change |
| 12 | Owner rulings round 2 (6.2): one Install button on the front page that opens the docs install page; the install page with one section per system; Benchmarks and Community in the menu; "No telemetry, no cookies" on every page; dark by default in the docs; browser-language start | M | Site and docs tests; the site static and quality checks; before/after rendered checks at 1440 and 390 px; no cookie and no request to another host on any page; every old install link lands on the install page |
| 13 | Benchmark section on the front page (ruling 16): speed and task results per machine, method linked; the menu's Benchmarks link then points to it | M | Every figure comes from a repository file with its release and date; the method link resolves; no figure without a source |
| 14 | Sourced comparison table naming Claude Code and Codex (ruling 17) | M | Each cell cites a source and a date; no claim without a source; both products named as the owner asked |
| 15 | Quotes section (ruling 22) | S | Waits for three real quotes approved by the owner; never invented; not built before |

## 11. Open owner questions (all, with defaults)

1. **Headline (one question; the candidates side by side).** Default: A of section 2. The candidates:
   - **A** (the design's default, section 2): "One model on your desk. Ragon on your other devices."
   - **B** (section 2): "Put your AI on your desk. Take Ragon with you."
   - **C** (section 2): "Code here. Run the model on hardware you own."
   - **T** (the official tagline): "Frontier AI on hardware you own." Stays the official tagline whichever headline is picked; the question is only whether it is also the headline.
   - **D** (the front-page research, section 8): "Your code never leaves your machine. Check it: 0 outbound connections." with the audit output beside it; that research moves "Frontier AI" to the second hero line.
   Section 8 argues that D is the one claim a visitor can check on their own machine; section 2 argues for A because it answers "what machines" first. This spec does not decide.
2. Pending marks: answered (6.1).
3. Eight maker marks: answered (6.1).
4. AMD, Mac and Windows marks. Default as in 6.1.
5. Integration marks. Default as in 6.1.
6. Future tiers and Linux desktop (the rest after ruling 5). Default as in 6.1.
7. Picker and launch (the rest after ruling 8). Default as in 6.1.
8. Short install link, and the install-box section's short address on our own domain (the same question). Default: keep the GitHub release URL; the alternative is a stub on our own domain that fetches the release's install.sh, with the signature still verified.
9. May the install box state "about 20 GB" and, later, a measured time? Default: yes for the size now; the time only after a measured run on a reference DGX Spark and client.
10. Say "No cloud account" in place of "No account", given the local sign-in at first start? Default: yes.
11. Change install.sh's last line to name the first command? Default: yes, one line, no new claim.
12. Add node-removal documentation before the page says "easy to undo"? Default: yes; the page leaves "undo" out until it exists.

Answered by the owner on 2026-12-01 and no longer questions: the document name, the DGX Spark wording, real logos, the star count (button, menu, build time, no floor), "Coming in 0.9.10" marking, the "DGX Spark and compatible machines" phrase, and the go-live-now timing (6.0).

## 12. Owner answers of 2026-12-01 that bind this page

Source: `scratch/research-site-philosophy-answers.md`; rules in `scratch/briefs/RULES-site.md` (rules 2a and 12 to 19).

1. **Every-page line.** "Ragon sends nothing" in all 20 languages, linking to the privacy page (ruling 23 above). The install box and picker set no cookie of their own; the picker keeps its role in the link.
2. **Voice.** Platform copy speaks as "we, the Ragon team"; no person, no company page.
3. **Praise block.** A block of real public posts, if added, follows rule 2a: posts as they are, photos served from our host, each linked to its original, removed on request, hidden until real posts exist. It is never in the first screen, so the install action stays the one action.
4. **Comparison.** Linked comparison pages carry "What X does well" and "Which should you pick" (`specs/DREAMFERENCE_AEO.md` section 11).
5. **Audience pages.** Three pages after launch (developers; teams whose code may not leave the building; owners of a DGX Spark or another supported box) re-order this page's compatibility facts and add no platform claim.
6. **Docs.** Pages that show platform facts get "Copy as Markdown" only, plus `/llms.txt`; no "Open in" buttons.

## Appendix A. Copy audit

Snapshot on 2026-12-01 at commit `10b5e8ebada350ead24066bc4d035f01cfed2a46`. The [live Pages build stamp](https://ragon.dreamference.ai/build.txt) matched the checkout. All 42 current and legacy front-page routes matched their checked-in HTML byte for byte after removing the injected build meta tag. The [live docs entry](https://ragon.dreamference.ai/docs/) served the MkDocs GB10 description. [The Pages workflow](../.github/workflows/docs.yml) builds MkDocs at `/docs/`, copies the front page artifact and stamps it. Source rows below give the localized wording that feeds those built routes. The main and legacy install sections include shared controls and requirement strings for context. Hardware-specific lines in docs remain scoped to those procedures.

| Built location | Current wording or behavior | Source and disposition |
| --- | --- | --- |
| `website/index.html:6–9,52–58` and `website/en/index.html` | “Frontier AI on hardware you own.” is already the title/tagline. “Ragon runs AI on your own machine. No account, no bill per use.” sits above “Runs on every GB10” and a lone Bash command. Description says “all of it runs on your own GB10” | `website/src/next/page.html:6–11`, `website/src/next/sections/hero.html:1–14` and the hero and shared metadata keys below |
| `website/index.html:41,64–65,421,440–467` | Platforms menu says “The machine that runs the model: any GB10 system.” Maker strip says “Runs on every GB10” and shows eight maker names as text. “Another computer” borrows the GB10's model. Install tiles show GB10 node, Linux laptop client, Mac client and Windows 11 preview client | `website/src/next/sections/{top,hero-machines,surfaces,platforms}.html` and their keys below. “Runs on GB10 machines from” was wording proposed in maker research. This live build uses “Runs on every GB10” |
| `website/index.html:496–501,545–546` | “Do I need a GB10?”, “What do I need besides the machine?”, the GB10-specific model answer and “Can I use a laptop as a client?” The bottom copy action repeats Bash | FAQ keys and `website/src/next/sections/cta.html`. Scope prerequisites to the node option and reopen the same picker |
| `website/old/index.html:7,39,42,73,143,167,188–194,257,269,345,371–381` and `website/old/<locale>/index.html` | Archived landing pages still say “all of it runs on your own GB10”; install, requirements and share descriptions come from legacy strings below | `website/src/index.template.html:18–25,84,167–168` provides archive share fields, the “GB10 · 0 egress” mock node and a maker list. Preserve the archive route and update its reusable install and sharing claims |
| `website/assets/og/main.svg:29–32` and `website/assets/og/main.png` | Current card reads “Nothing leaves the machine.” and “Ragon”. It gives no platform information. The current front page provides an image but omits separate Open Graph title/description and large-card metadata | Add the role-based message and output metadata |
| `website/assets/og.png` (bitmap, no source line) | Legacy social image reads “Private AI on your DGX Spark.” | Explicitly narrows Ragon to a single GB10 make. Replace alongside the primary social asset |
| `/docs/` HTML line 9 | Description says Ragon “runs entirely on a desk-side NVIDIA GB10 machine” | `mkdocs.yml:3` and `docs/index.md:5,10`. Source audit below covers docs pages affected |
| GitHub About field (API, no source line) | Starts “DGX Spark & GB10 software: a private, fully local AI coding agent, chat and desktop app.” Followed by eight GB10 products and “no account” | Replace using §2 on authorized rollout |
| `docs/dev/release-notes.md:24–42` and `specs/DREAMFERENCE_RELEASE_0.9.9.md:63` | Generic template has “What you get” and “Known issues”, with no compatibility slot. v0.9.9 notes say “models are served on a GB10 only” | Scope the real v0.9.9 limit explicitly to model serving and state client availability in the new slot. Previous published release statements remain historical |
| `AGENTS.md:18` | The project summary says “targeting single-node NVIDIA GB10” | Internal evidence for the original target. The public support matrix governs product copy |

The following inventory has 987 source rows, including 389 current website strings, 20 shared definitions, 420 legacy strings, 149 README, MkDocs and user-doc excerpts, and nine asset or release-source excerpts. Counts describe audited string locations, including scoped requirements and client copy, rather than distinct defects. In the exact-wording tables HTML markup is stripped and a full-width pipe or return marker preserves table structure.

### A.1 Current front-page and metadata strings

| File and line | Current wording |
| --- | --- |
| `website/src/next/pending/hero.json:2` · `hero.intro` | Ragon runs AI on your own machine. No account, no bill per use. |
| `website/i18n/next/hero/ar.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/bn.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/de.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/en.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/es.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/fr.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/ha.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/hi.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/id.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/ja.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/mr.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/pcm.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/pt.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/ru.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/sw.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/te.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/tr.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/ur.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/vi.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero/zh.json:7` · `hero.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/hero-machines/ar.json:2` · `hero-machines.caption` | يعمل على كل جهاز GB10 |
| `website/i18n/next/hero-machines/bn.json:2` · `hero-machines.caption` | প্রতিটি GB10-এ চলে |
| `website/i18n/next/hero-machines/de.json:2` · `hero-machines.caption` | Läuft auf jeder GB10 |
| `website/i18n/next/hero-machines/en.json:2` · `hero-machines.caption` | Runs on every GB10 |
| `website/i18n/next/hero-machines/es.json:2` · `hero-machines.caption` | Funciona en cualquier GB10 |
| `website/i18n/next/hero-machines/fr.json:2` · `hero-machines.caption` | Fonctionne sur chaque GB10 |
| `website/i18n/next/hero-machines/ha.json:2` · `hero-machines.caption` | Yana gudana a kowane GB10 |
| `website/i18n/next/hero-machines/hi.json:2` · `hero-machines.caption` | हर GB10 पर चलता है |
| `website/i18n/next/hero-machines/id.json:2` · `hero-machines.caption` | Berjalan di setiap GB10 |
| `website/i18n/next/hero-machines/ja.json:2` · `hero-machines.caption` | どの GB10 でも動きます |
| `website/i18n/next/hero-machines/mr.json:2` · `hero-machines.caption` | प्रत्येक GB10 वर चालते |
| `website/i18n/next/hero-machines/pcm.json:2` · `hero-machines.caption` | E dey run for every GB10 |
| `website/i18n/next/hero-machines/pt.json:2` · `hero-machines.caption` | Roda em toda GB10 |
| `website/i18n/next/hero-machines/ru.json:2` · `hero-machines.caption` | Работает на каждой GB10 |
| `website/i18n/next/hero-machines/sw.json:2` · `hero-machines.caption` | Inaendeshwa kwenye kila GB10 |
| `website/i18n/next/hero-machines/te.json:2` · `hero-machines.caption` | ప్రతి GB10 పై నడుస్తుంది |
| `website/i18n/next/hero-machines/tr.json:2` · `hero-machines.caption` | Her GB10 üzerinde çalışır |
| `website/i18n/next/hero-machines/ur.json:2` · `hero-machines.caption` | ہر GB10 پر چلتا ہے |
| `website/i18n/next/hero-machines/vi.json:2` · `hero-machines.caption` | Chạy trên mọi GB10 |
| `website/i18n/next/hero-machines/zh.json:2` · `hero-machines.caption` | 可在每台 GB10 上运行 |
| `website/src/next/pending/platforms.json:2` · `platforms.hardware` | GB10 machines |
| `website/src/next/pending/platforms.json:3` · `platforms.hardware_note` | These models share the GB10 chip and 128 GB of unified memory. |
| `website/i18n/next/platforms/ar.json:3` · `platforms.lead` | لكل منصة أمر تثبيت واحد، وهو الأمر نفسه المذكور في دليل البداية. |
| `website/i18n/next/platforms/ar.json:4` · `platforms.tile_node` | عقدة NVIDIA GB10 |
| `website/i18n/next/platforms/ar.json:5` · `platforms.tile_linux` | حاسوب محمول بنظام Linux (عميل) |
| `website/i18n/next/platforms/ar.json:6` · `platforms.tile_mac` | عميل macOS |
| `website/i18n/next/platforms/ar.json:7` · `platforms.tile_windows` | عميل Windows 11 (معاينة) |
| `website/i18n/next/platforms/ar.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/ar.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/ar.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/bn.json:3` · `platforms.lead` | প্রতিটি প্ল্যাটফর্মের একটিই ইনস্টল কমান্ড আছে। এটি শুরু করার গাইডের কমান্ডের মতোই। |
| `website/i18n/next/platforms/bn.json:4` · `platforms.tile_node` | NVIDIA GB10 নোড |
| `website/i18n/next/platforms/bn.json:5` · `platforms.tile_linux` | Linux ল্যাপটপ ক্লায়েন্ট |
| `website/i18n/next/platforms/bn.json:6` · `platforms.tile_mac` | Mac ক্লায়েন্ট |
| `website/i18n/next/platforms/bn.json:7` · `platforms.tile_windows` | Windows 11 ক্লায়েন্ট (প্রিভিউ) |
| `website/i18n/next/platforms/bn.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/bn.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/bn.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/de.json:3` · `platforms.lead` | Jede Plattform hat einen einzigen Installationsbefehl. Es ist derselbe Befehl wie im Einstiegsleitfaden. |
| `website/i18n/next/platforms/de.json:4` · `platforms.tile_node` | NVIDIA-GB10-Knoten |
| `website/i18n/next/platforms/de.json:5` · `platforms.tile_linux` | Linux-Laptop als Client |
| `website/i18n/next/platforms/de.json:6` · `platforms.tile_mac` | Mac als Client |
| `website/i18n/next/platforms/de.json:7` · `platforms.tile_windows` | Windows-11-Client (Vorschau) |
| `website/i18n/next/platforms/de.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/de.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/de.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/en.json:3` · `platforms.lead` | Each platform has one install command. It is the same command as in the getting-started guide. |
| `website/i18n/next/platforms/en.json:4` · `platforms.tile_node` | NVIDIA GB10 node |
| `website/i18n/next/platforms/en.json:5` · `platforms.tile_linux` | Linux laptop client |
| `website/i18n/next/platforms/en.json:6` · `platforms.tile_mac` | Mac client |
| `website/i18n/next/platforms/en.json:7` · `platforms.tile_windows` | Windows 11 client (preview) |
| `website/i18n/next/platforms/en.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/en.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/en.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/es.json:3` · `platforms.lead` | Cada plataforma tiene un solo comando de instalación. Es el mismo comando que aparece en la guía de primeros pasos. |
| `website/i18n/next/platforms/es.json:4` · `platforms.tile_node` | Nodo NVIDIA GB10 |
| `website/i18n/next/platforms/es.json:5` · `platforms.tile_linux` | Portátil Linux como cliente |
| `website/i18n/next/platforms/es.json:6` · `platforms.tile_mac` | Mac como cliente |
| `website/i18n/next/platforms/es.json:7` · `platforms.tile_windows` | Cliente Windows 11 (vista previa) |
| `website/i18n/next/platforms/es.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/es.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/es.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/fr.json:3` · `platforms.lead` | Chaque plateforme a une seule commande d'installation. C'est la même que dans le guide de démarrage. |
| `website/i18n/next/platforms/fr.json:4` · `platforms.tile_node` | Nœud NVIDIA GB10 |
| `website/i18n/next/platforms/fr.json:5` · `platforms.tile_linux` | Portable Linux en client |
| `website/i18n/next/platforms/fr.json:6` · `platforms.tile_mac` | Mac en client |
| `website/i18n/next/platforms/fr.json:7` · `platforms.tile_windows` | Client Windows 11 (préversion) |
| `website/i18n/next/platforms/fr.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/fr.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/fr.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/ha.json:3` · `platforms.lead` | Kowane dandali yana da umarnin shigarwa guda ɗaya. Iri ɗaya ne da wanda ke cikin jagorar farawa. |
| `website/i18n/next/platforms/ha.json:4` · `platforms.tile_node` | Nodin NVIDIA GB10 |
| `website/i18n/next/platforms/ha.json:5` · `platforms.tile_linux` | Kwamfutar tafi-da-gidanka ta Linux |
| `website/i18n/next/platforms/ha.json:6` · `platforms.tile_mac` | Abokin ciniki na Mac |
| `website/i18n/next/platforms/ha.json:7` · `platforms.tile_windows` | Abokin ciniki na Windows 11 (samfoti) |
| `website/i18n/next/platforms/ha.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/ha.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/ha.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/hi.json:3` · `platforms.lead` | हर प्लेटफ़ॉर्म का एक इंस्टॉल कमांड है। यह वही कमांड है जो शुरुआती गाइड में है। |
| `website/i18n/next/platforms/hi.json:4` · `platforms.tile_node` | NVIDIA GB10 नोड |
| `website/i18n/next/platforms/hi.json:5` · `platforms.tile_linux` | Linux लैपटॉप क्लाइंट |
| `website/i18n/next/platforms/hi.json:6` · `platforms.tile_mac` | Mac क्लाइंट |
| `website/i18n/next/platforms/hi.json:7` · `platforms.tile_windows` | Windows 11 क्लाइंट (प्रिव्यू) |
| `website/i18n/next/platforms/hi.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/hi.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/hi.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/id.json:3` · `platforms.lead` | Setiap platform punya satu perintah instal. Perintahnya sama dengan yang ada di panduan memulai. |
| `website/i18n/next/platforms/id.json:4` · `platforms.tile_node` | Node NVIDIA GB10 |
| `website/i18n/next/platforms/id.json:5` · `platforms.tile_linux` | Klien laptop Linux |
| `website/i18n/next/platforms/id.json:6` · `platforms.tile_mac` | Klien Mac |
| `website/i18n/next/platforms/id.json:7` · `platforms.tile_windows` | Klien Windows 11 (pratinjau) |
| `website/i18n/next/platforms/id.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/id.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/id.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/ja.json:3` · `platforms.lead` | 各プラットフォームにはインストールコマンドが 1 つあります。はじめにガイドにあるものと同じコマンドです。 |
| `website/i18n/next/platforms/ja.json:4` · `platforms.tile_node` | NVIDIA GB10 ノード |
| `website/i18n/next/platforms/ja.json:5` · `platforms.tile_linux` | Linux ノートパソコンのクライアント |
| `website/i18n/next/platforms/ja.json:6` · `platforms.tile_mac` | Mac クライアント |
| `website/i18n/next/platforms/ja.json:7` · `platforms.tile_windows` | Windows 11 クライアント（プレビュー） |
| `website/i18n/next/platforms/ja.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/ja.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/ja.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/mr.json:3` · `platforms.lead` | प्रत्येक प्लॅटफॉर्मसाठी एक इंस्टॉल कमांड आहे. ती सुरुवात मार्गदर्शकातील कमांडच आहे. |
| `website/i18n/next/platforms/mr.json:4` · `platforms.tile_node` | NVIDIA GB10 नोड |
| `website/i18n/next/platforms/mr.json:5` · `platforms.tile_linux` | Linux लॅपटॉप क्लायंट |
| `website/i18n/next/platforms/mr.json:6` · `platforms.tile_mac` | Mac क्लायंट |
| `website/i18n/next/platforms/mr.json:7` · `platforms.tile_windows` | Windows 11 क्लायंट (पूर्वावलोकन) |
| `website/i18n/next/platforms/mr.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/mr.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/mr.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/pcm.json:3` · `platforms.lead` | Each platform get one install command. E be di same command as for di getting-started guide. |
| `website/i18n/next/platforms/pcm.json:4` · `platforms.tile_node` | Node NVIDIA GB10 |
| `website/i18n/next/platforms/pcm.json:5` · `platforms.tile_linux` | Client for Linux laptop |
| `website/i18n/next/platforms/pcm.json:6` · `platforms.tile_mac` | Client for Mac |
| `website/i18n/next/platforms/pcm.json:7` · `platforms.tile_windows` | Client for Windows 11 (preview) |
| `website/i18n/next/platforms/pcm.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/pcm.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/pcm.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/pt.json:3` · `platforms.lead` | Cada plataforma tem um comando de instalação. É o mesmo comando do guia de primeiros passos. |
| `website/i18n/next/platforms/pt.json:4` · `platforms.tile_node` | Nó NVIDIA GB10 |
| `website/i18n/next/platforms/pt.json:5` · `platforms.tile_linux` | Cliente para notebook Linux |
| `website/i18n/next/platforms/pt.json:6` · `platforms.tile_mac` | Cliente para Mac |
| `website/i18n/next/platforms/pt.json:7` · `platforms.tile_windows` | Cliente para Windows 11 (prévia) |
| `website/i18n/next/platforms/pt.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/pt.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/pt.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/ru.json:3` · `platforms.lead` | У каждой платформы есть одна команда установки. Это та же команда, что и в руководстве по началу работы. |
| `website/i18n/next/platforms/ru.json:4` · `platforms.tile_node` | Узел NVIDIA GB10 |
| `website/i18n/next/platforms/ru.json:5` · `platforms.tile_linux` | Клиент для ноутбука на Linux |
| `website/i18n/next/platforms/ru.json:6` · `platforms.tile_mac` | Клиент для Mac |
| `website/i18n/next/platforms/ru.json:7` · `platforms.tile_windows` | Клиент для Windows 11 (превью) |
| `website/i18n/next/platforms/ru.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/ru.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/ru.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/sw.json:3` · `platforms.lead` | Kila jukwaa lina amri moja ya kusakinisha. Ni amri ileile iliyo kwenye mwongozo wa kuanza. |
| `website/i18n/next/platforms/sw.json:4` · `platforms.tile_node` | Nodi ya NVIDIA GB10 |
| `website/i18n/next/platforms/sw.json:5` · `platforms.tile_linux` | Mteja wa kompyuta ndogo ya Linux |
| `website/i18n/next/platforms/sw.json:6` · `platforms.tile_mac` | Mteja wa Mac |
| `website/i18n/next/platforms/sw.json:7` · `platforms.tile_windows` | Mteja wa Windows 11 (onyesho la awali) |
| `website/i18n/next/platforms/sw.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/sw.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/sw.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/te.json:3` · `platforms.lead` | ప్రతి ప్లాట్‌ఫారమ్‌కు ఒక ఇన్‌స్టాల్ ఆదేశం ఉంది. ఇది ప్రారంభించే గైడ్‌లోని అదే ఆదేశం. |
| `website/i18n/next/platforms/te.json:4` · `platforms.tile_node` | NVIDIA GB10 నోడ్ |
| `website/i18n/next/platforms/te.json:5` · `platforms.tile_linux` | Linux ల్యాప్‌టాప్ క్లయింట్ |
| `website/i18n/next/platforms/te.json:6` · `platforms.tile_mac` | Mac క్లయింట్ |
| `website/i18n/next/platforms/te.json:7` · `platforms.tile_windows` | Windows 11 క్లయింట్ (ప్రివ్యూ) |
| `website/i18n/next/platforms/te.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/te.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/te.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/tr.json:3` · `platforms.lead` | Her platformun tek bir kurulum komutu var. Bu, başlangıç kılavuzundaki komutla aynıdır. |
| `website/i18n/next/platforms/tr.json:4` · `platforms.tile_node` | NVIDIA GB10 düğümü |
| `website/i18n/next/platforms/tr.json:5` · `platforms.tile_linux` | Linux dizüstü istemcisi |
| `website/i18n/next/platforms/tr.json:6` · `platforms.tile_mac` | Mac istemcisi |
| `website/i18n/next/platforms/tr.json:7` · `platforms.tile_windows` | Windows 11 istemcisi (önizleme) |
| `website/i18n/next/platforms/tr.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/tr.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/tr.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/ur.json:3` · `platforms.lead` | ہر پلیٹ فارم کے لیے ایک ہی انسٹالیشن کمانڈ ہے۔ یہ شروع کرنے کی گائیڈ والی کمانڈ جیسی ہے۔ |
| `website/i18n/next/platforms/ur.json:4` · `platforms.tile_node` | NVIDIA GB10 نوڈ |
| `website/i18n/next/platforms/ur.json:5` · `platforms.tile_linux` | Linux لیپ ٹاپ کلائنٹ |
| `website/i18n/next/platforms/ur.json:6` · `platforms.tile_mac` | Mac کلائنٹ |
| `website/i18n/next/platforms/ur.json:7` · `platforms.tile_windows` | Windows 11 کلائنٹ (پریویو) |
| `website/i18n/next/platforms/ur.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/ur.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/ur.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/vi.json:3` · `platforms.lead` | Mỗi nền tảng có một lệnh cài đặt. Đó là cùng lệnh như trong hướng dẫn bắt đầu. |
| `website/i18n/next/platforms/vi.json:4` · `platforms.tile_node` | Nút NVIDIA GB10 |
| `website/i18n/next/platforms/vi.json:5` · `platforms.tile_linux` | Máy tính xách tay Linux |
| `website/i18n/next/platforms/vi.json:6` · `platforms.tile_mac` | Máy Mac |
| `website/i18n/next/platforms/vi.json:7` · `platforms.tile_windows` | Máy Windows 11 (bản xem trước) |
| `website/i18n/next/platforms/vi.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/vi.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/vi.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/i18n/next/platforms/zh.json:3` · `platforms.lead` | 每个平台只有一条安装命令，与快速开始指南中的命令相同。 |
| `website/i18n/next/platforms/zh.json:4` · `platforms.tile_node` | NVIDIA GB10 节点 |
| `website/i18n/next/platforms/zh.json:5` · `platforms.tile_linux` | Linux 笔记本客户端 |
| `website/i18n/next/platforms/zh.json:6` · `platforms.tile_mac` | Mac 客户端 |
| `website/i18n/next/platforms/zh.json:7` · `platforms.tile_windows` | Windows 11 客户端（预览版） |
| `website/i18n/next/platforms/zh.json:8` · `platforms.install_sh` | curl -fsSLO https://github.com/dreamference/ragon/releases/latest/download/install.sh ↵ bash install.sh |
| `website/i18n/next/platforms/zh.json:9` · `platforms.install_cmd` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `website/i18n/next/platforms/zh.json:10` · `platforms.install_ps1` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `website/src/next/pending/top.json:5` · `top.d_node` | The machine that runs the model: any GB10 system. |
| `website/src/next/pending/top.json:6` · `top.d_linux` | Use the model on your GB10 from a Linux laptop. |
| `website/src/next/pending/top.json:7` · `top.d_mac` | The client and the desktop app for a Mac. |
| `website/src/next/pending/top.json:8` · `top.d_windows` | A client for Windows 11, in preview. |
| `website/src/next/pending/faq.json:2` · `faq.q6` | Can I use a laptop as a client? |
| `website/src/next/pending/faq.json:3` · `faq.a6` | Yes. Enable the node on your GB10, install the client on your laptop and pair the two on your local network. The GB10 runs the model. |
| `website/i18n/next/faq/ar.json:3` · `faq.q1` | هل أحتاج إلى جهاز GB10؟ |
| `website/i18n/next/faq/ar.json:4` · `faq.a1` | نعم، لتشغيل النموذج. أجهزتك الأخرى عملاء يستعيرونه: Linux (Arm أو x86) وmacOS بأمر التثبيت نفسه، وWindows (Arm أو x86، معاينة) مع سكربت التثبيت بـ PowerShell. |
| `website/i18n/next/faq/ar.json:7` · `faq.q3` | ما الذي أحتاجه إلى جانب الجهاز؟ |
| `website/i18n/next/faq/ar.json:8` · `faq.a3` | نظام التشغيل الذي يأتي معه (DGX OS 7، أو Ubuntu 24.04 حيث تقدمه NVIDIA)، وDocker مع NVIDIA Container Toolkit، وPython 3 وGit. على Ubuntu العادي، يخبرك ragon-admin host check بما هو ناقص. |
| `website/i18n/next/faq/ar.json:11` · `faq.q5` | أي نموذج يعمل؟ |
| `website/i18n/next/faq/ar.json:12` · `faq.a5` | Qwen3.8-27B بصيغة NVIDIA ذات 4 بتات NVFP4، يقدّمه محرّكنا الخاص ragon-serve، ومعه مساعد تخمين صغير اسمه drafter. اخترنا كل ذلك وضبطناه لجهاز GB10. تأخذ الأوزان نحو 20 GB، وبينما يعمل النموذج تبقى نحو 38 GB من ذاكرة الجهاز حرة. |
| `website/i18n/next/faq/bn.json:3` · `faq.q1` | আমার কি GB10 লাগবে? |
| `website/i18n/next/faq/bn.json:4` · `faq.a1` | হ্যাঁ, মডেল চালানোর জন্য। আপনার অন্য কম্পিউটারগুলো এটি ধার নেওয়া ক্লায়েন্ট: একই ইনস্টল কমান্ডে Linux (Arm বা x86) ও macOS, আর PowerShell ইনস্টল স্ক্রিপ্ট সহ Windows (Arm বা x86, প্রিভিউ)। |
| `website/i18n/next/faq/bn.json:7` · `faq.q3` | যন্ত্র ছাড়া আর কী লাগবে? |
| `website/i18n/next/faq/bn.json:8` · `faq.a3` | যন্ত্রের সঙ্গে আসা অপারেটিং সিস্টেম (DGX OS 7, অথবা NVIDIA যেখানে দেয় সেখানে Ubuntu 24.04), NVIDIA Container Toolkit সহ Docker, Python 3 ও Git। সাধারণ Ubuntu-তে ragon-admin host check বলে দেবে কী বাকি আছে। |
| `website/i18n/next/faq/bn.json:11` · `faq.q5` | কোন মডেল চলে? |
| `website/i18n/next/faq/bn.json:12` · `faq.a5` | Qwen3.8-27B, NVIDIA-র 4-বিট ফরম্যাট NVFP4-তে, আমাদের নিজস্ব ইঞ্জিন ragon-serve-এর মাধ্যমে, সঙ্গে drafter নামে একটি ছোট অনুমানকারী সহায়ক। এই সবকিছু আমরা GB10-এর জন্য বেছে নিয়ে সাজিয়েছি। ওয়েটস প্রায় 20 GB নেয়, আর মডেল চলার সময় যন্ত্রের প্রায় 38 GB মেমরি খালি থাকে। |
| `website/i18n/next/faq/de.json:3` · `faq.q1` | Brauche ich eine GB10? |
| `website/i18n/next/faq/de.json:4` · `faq.a1` | Ja, um das Modell auszuführen. Ihre anderen Computer sind Clients, die es mitnutzen: Linux (Arm oder x86) und macOS mit demselben Installationsbefehl sowie Windows (Arm oder x86, Vorschau) mit dem PowerShell-Installationsskript. |
| `website/i18n/next/faq/de.json:7` · `faq.q3` | Was brauche ich außer dem Rechner? |
| `website/i18n/next/faq/de.json:8` · `faq.a3` | Das Betriebssystem, das mit dem Gerät kommt (DGX OS 7 oder Ubuntu 24.04, wo NVIDIA es anbietet), Docker mit dem NVIDIA Container Toolkit, Python 3 und Git. Unter einem normalen Ubuntu zeigt ragon-admin host check was fehlt. |
| `website/i18n/next/faq/de.json:11` · `faq.q5` | Welches Modell läuft? |
| `website/i18n/next/faq/de.json:12` · `faq.a5` | Qwen3.8-27B im 4-Bit-Format NVFP4 von NVIDIA, bereitgestellt von unserer eigenen Engine ragon-serve, mit einem kleinen Vorschlags-Helfer namens drafter. Wir haben alles für die GB10 ausgewählt und abgestimmt. Die Gewichte brauchen rund 20 GB, und während es läuft, bleiben rund 38 GB des Arbeitsspeichers frei. |
| `website/i18n/next/faq/en.json:3` · `faq.q1` | Do I need a GB10? |
| `website/i18n/next/faq/en.json:4` · `faq.a1` | Yes, to run the model. Your other computers are clients that borrow it: Linux (Arm or x86) and macOS with the same install command, and Windows (Arm or x86, preview) with the PowerShell install script. |
| `website/i18n/next/faq/en.json:7` · `faq.q3` | What do I need besides the machine? |
| `website/i18n/next/faq/en.json:8` · `faq.a3` | The operating system it comes with (DGX OS 7, or Ubuntu 24.04 where NVIDIA offers it), Docker with the NVIDIA Container Toolkit, Python 3 and Git. On plain Ubuntu, ragon-admin host check tells you what is missing. |
| `website/i18n/next/faq/en.json:11` · `faq.q5` | Which model does it run? |
| `website/i18n/next/faq/en.json:12` · `faq.a5` | Qwen3.8-27B, in NVIDIA's 4-bit format NVFP4, served by our own engine, ragon-serve, with a small guessing helper called a drafter. We chose and tuned all of it for the GB10. The weights take about 20 GB, and while it runs, about 38 GB of the machine's memory stays free. |
| `website/i18n/next/faq/es.json:3` · `faq.q1` | ¿Necesito una GB10? |
| `website/i18n/next/faq/es.json:4` · `faq.a1` | Sí, para ejecutar el modelo. Sus otros equipos son clientes que lo usan prestado: Linux (Arm o x86) y macOS con el mismo comando de instalación, y Windows (Arm o x86, en vista previa) con el script de instalación de PowerShell. |
| `website/i18n/next/faq/es.json:7` · `faq.q3` | ¿Qué necesito además del equipo? |
| `website/i18n/next/faq/es.json:8` · `faq.a3` | El sistema operativo que trae (DGX OS 7, o Ubuntu 24.04 donde NVIDIA lo ofrece), Docker con el NVIDIA Container Toolkit, Python 3 y Git. En un Ubuntu normal, ragon-admin host check le dice qué falta. |
| `website/i18n/next/faq/es.json:11` · `faq.q5` | ¿Qué modelo se ejecuta? |
| `website/i18n/next/faq/es.json:12` · `faq.a5` | Qwen3.8-27B, en el formato de 4 bits de NVIDIA NVFP4, servido por nuestro propio motor, ragon-serve, con un pequeño asistente de adivinanza llamado drafter. Lo elegimos y ajustamos todo para la GB10. Los pesos ocupan unos 20 GB, y mientras se ejecuta quedan libres unos 38 GB de la memoria del equipo. |
| `website/i18n/next/faq/fr.json:3` · `faq.q1` | Ai-je besoin d'une GB10 ? |
| `website/i18n/next/faq/fr.json:4` · `faq.a1` | Oui, pour faire tourner le modèle. Vos autres ordinateurs sont des clients qui l'empruntent : Linux (Arm ou x86) et macOS avec la même commande d'installation, et Windows (Arm ou x86, en préversion) avec le script d'installation PowerShell. |
| `website/i18n/next/faq/fr.json:7` · `faq.q3` | De quoi ai-je besoin en plus de la machine ? |
| `website/i18n/next/faq/fr.json:8` · `faq.a3` | Du système d'exploitation livré avec (DGX OS 7, ou Ubuntu 24.04 là où NVIDIA le propose), de Docker avec le NVIDIA Container Toolkit, de Python 3 et de Git. Sur un Ubuntu classique, ragon-admin host check indique ce qui manque. |
| `website/i18n/next/faq/fr.json:11` · `faq.q5` | Quel modèle fonctionne ? |
| `website/i18n/next/faq/fr.json:12` · `faq.a5` | Qwen3.8-27B, au format 4 bits NVIDIA NVFP4, servi par notre propre moteur, ragon-serve, avec un petit assistant de prédiction appelé drafter. Nous avons choisi et réglé l'ensemble pour la GB10. Les poids occupent environ 20 GB, et pendant son fonctionnement environ 38 GB de la mémoire de la machine restent libres. |
| `website/i18n/next/faq/ha.json:3` · `faq.q1` | Ina bukatar GB10? |
| `website/i18n/next/faq/ha.json:4` · `faq.a1` | Eh, don gudanar da samfurin. Sauran kwamfutocinka abokan ciniki ne da ke aro shi: Linux (Arm ko x86) da macOS da umarnin shigarwa iri ɗaya, da Windows (Arm ko x86, samfoti) tare da rubutun shigar PowerShell. |
| `website/i18n/next/faq/ha.json:7` · `faq.q3` | Me ake bukata banda na'urar? |
| `website/i18n/next/faq/ha.json:8` · `faq.a3` | Tsarin aikin da ya zo da shi (DGX OS 7, ko Ubuntu 24.04 inda NVIDIA take bayarwa), Docker tare da NVIDIA Container Toolkit, Python 3 da Git. A kan Ubuntu na yau da kullum, ragon-admin host check zai gaya maka abin da ya ɓace. |
| `website/i18n/next/faq/ha.json:11` · `faq.q5` | Wane samfuri yake gudanarwa? |
| `website/i18n/next/faq/ha.json:12` · `faq.a5` | Qwen3.8-27B, a tsarin 4-bit na NVIDIA NVFP4, injinmu ragon-serve ne ke aiki da shi, tare da ƙaramin mataimakin hasashe da ake kira drafter. Mun zaɓa mun kuma daidaita duka don GB10. Nauyin samfurin yana ɗaukar kimanin 20 GB, kuma yayin da yake gudana, kimanin 38 GB na ƙwaƙwalwar na'urar yana zama kyauta. |
| `website/i18n/next/faq/hi.json:3` · `faq.q1` | क्या मुझे GB10 चाहिए? |
| `website/i18n/next/faq/hi.json:4` · `faq.a1` | हाँ, मॉडल चलाने के लिए। आपके दूसरे कंप्यूटर क्लाइंट हैं जो इसे उधार लेते हैं: Linux (Arm या x86) और macOS समान इंस्टॉल कमांड के साथ, और Windows (Arm या x86, प्रिव्यू) PowerShell इंस्टॉल स्क्रिप्ट के साथ। |
| `website/i18n/next/faq/hi.json:7` · `faq.q3` | मशीन के अलावा मुझे और क्या चाहिए? |
| `website/i18n/next/faq/hi.json:8` · `faq.a3` | उसके साथ आने वाला ऑपरेटिंग सिस्टम (DGX OS 7, या जहाँ NVIDIA देता है वहाँ Ubuntu 24.04), NVIDIA Container Toolkit के साथ Docker, Python 3 और Git। सादे Ubuntu पर, ragon-admin host check बताता है कि क्या गायब है। |
| `website/i18n/next/faq/hi.json:11` · `faq.q5` | कौन सा मॉडल चलता है? |
| `website/i18n/next/faq/hi.json:12` · `faq.a5` | Qwen3.8-27B, NVIDIA के 4-बिट फ़ॉर्मेट NVFP4 में, हमारे अपने इंजन ragon-serve द्वारा सर्व किया जाता है, साथ में drafter नाम का एक छोटा अनुमान सहायक। हमने इसे GB10 के लिए चुना और ट्यून किया। वज़न लगभग 20 GB लेते हैं, और चलने के दौरान मशीन की लगभग 38 GB मेमोरी खाली रहती है। |
| `website/i18n/next/faq/id.json:3` · `faq.q1` | Apakah saya perlu GB10? |
| `website/i18n/next/faq/id.json:4` · `faq.a1` | Ya, untuk menjalankan model. Komputer Anda yang lain adalah klien yang meminjamnya: Linux (Arm atau x86) dan macOS dengan perintah instal yang sama, serta Windows (Arm atau x86, pratinjau) dengan skrip instal PowerShell. |
| `website/i18n/next/faq/id.json:7` · `faq.q3` | Apa lagi yang saya butuhkan selain mesinnya? |
| `website/i18n/next/faq/id.json:8` · `faq.a3` | Sistem operasi yang sudah termasuk (DGX OS 7, atau Ubuntu 24.04 jika NVIDIA menyediakannya), Docker dengan NVIDIA Container Toolkit, Python 3, dan Git. Di Ubuntu biasa, ragon-admin host check memberi tahu apa yang kurang. |
| `website/i18n/next/faq/id.json:11` · `faq.q5` | Model apa yang dijalankannya? |
| `website/i18n/next/faq/id.json:12` · `faq.a5` | Qwen3.8-27B, dalam format 4-bit NVIDIA, NVFP4, dilayani oleh mesin kami sendiri, ragon-serve, dengan pembantu penebak kecil bernama drafter. Kami memilih dan menyetel semuanya untuk GB10. Bobotnya memakan sekitar 20 GB, dan saat berjalan, sekitar 38 GB memori mesin tetap kosong. |
| `website/i18n/next/faq/ja.json:3` · `faq.q1` | GB10 は必要ですか？ |
| `website/i18n/next/faq/ja.json:4` · `faq.a1` | モデルを動かすには必要です。他のコンピュータはそれを借りるクライアントになります。Linux（Arm または x86）と macOS は同じインストールコマンドで、Windows（Arm または x86、プレビュー）は PowerShell のインストールスクリプトで使えます。 |
| `website/i18n/next/faq/ja.json:7` · `faq.q3` | マシン以外に何が必要ですか？ |
| `website/i18n/next/faq/ja.json:8` · `faq.a3` | 付属の OS（DGX OS 7、または NVIDIA が提供する場合は Ubuntu 24.04）、NVIDIA Container Toolkit 付きの Docker、Python 3、Git です。素の Ubuntu では、ragon-admin host check で不足しているものがわかります。 |
| `website/i18n/next/faq/ja.json:11` · `faq.q5` | どのモデルが動きますか？ |
| `website/i18n/next/faq/ja.json:12` · `faq.a5` | Qwen3.8-27B を、NVIDIA の 4 ビット形式 NVFP4 で、当社のエンジン ragon-serve が提供します。drafter と呼ばれる小さな推測補助も併用します。GB10 向けに選び、調整しました。重みは約 20 GB で、動作中はマシンのメモリのうち約 38 GB が空いています。 |
| `website/i18n/next/faq/mr.json:3` · `faq.q1` | मला GB10 लागतो का? |
| `website/i18n/next/faq/mr.json:4` · `faq.a1` | मॉडेल चालवण्यासाठी हो. तुमचे इतर संगणक क्लायंट आहेत जे ते उधार घेतात: Linux (Arm किंवा x86) आणि macOS त्याच इंस्टॉल कमांडने, आणि Windows (Arm किंवा x86, पूर्वावलोकन) PowerShell इंस्टॉल स्क्रिप्ट सह. |
| `website/i18n/next/faq/mr.json:7` · `faq.q3` | मशीनशिवाय मला आणखी काय लागेल? |
| `website/i18n/next/faq/mr.json:8` · `faq.a3` | त्यासोबत येणारी ऑपरेटिंग सिस्टम (DGX OS 7, किंवा NVIDIA देते तिथे Ubuntu 24.04), NVIDIA Container Toolkit सह Docker, Python 3 आणि Git. साध्या Ubuntu वर, ragon-admin host check सांगते की काय गहाळ आहे. |
| `website/i18n/next/faq/mr.json:11` · `faq.q5` | कोणते मॉडेल चालते? |
| `website/i18n/next/faq/mr.json:12` · `faq.a5` | Qwen3.8-27B, NVIDIA च्या 4-बिट स्वरूप NVFP4 मध्ये, आमचे स्वतःचे इंजिन ragon-serve सर्व्ह करते, सोबत drafter नावाचा एक छोटा अंदाज सहाय्यक. आम्ही ते GB10 साठी निवडले आणि ट्यून केले. वजने सुमारे 20 GB घेतात, आणि चालू असताना मशीनची सुमारे 38 GB मेमरी मोकळी राहते. |
| `website/i18n/next/faq/pcm.json:3` · `faq.q1` | You need one GB10? |
| `website/i18n/next/faq/pcm.json:4` · `faq.a1` | Yes, to run di model. Your oda computers na clients wey dey borrow am: Linux (Arm or x86) and macOS with di same install command, and Windows (Arm or x86, preview) with di PowerShell install script. |
| `website/i18n/next/faq/pcm.json:7` · `faq.q3` | Wetin you need besides di machine? |
| `website/i18n/next/faq/pcm.json:8` · `faq.a3` | Di operating system wey e come with (DGX OS 7, or Ubuntu 24.04 where NVIDIA dey offer am), Docker with di NVIDIA Container Toolkit, Python 3 and Git. For plain Ubuntu, ragon-admin host check go tell you wetin dey miss. |
| `website/i18n/next/faq/pcm.json:11` · `faq.q5` | Which model e dey run? |
| `website/i18n/next/faq/pcm.json:12` · `faq.a5` | Qwen3.8-27B, for NVIDIA 4-bit format NVFP4, dem serve am with our own engine, ragon-serve, with small guessing helper wey dem call drafter. We choose and tune all of am for di GB10. Di weights dey take about 20 GB, and while e dey run, about 38 GB of di machine memory dey free. |
| `website/i18n/next/faq/pt.json:3` · `faq.q1` | Preciso de uma GB10? |
| `website/i18n/next/faq/pt.json:4` · `faq.a1` | Sim, para rodar o modelo. Os seus outros computadores são clientes que o pegam emprestado: Linux (Arm ou x86) e macOS com o mesmo comando de instalação, e Windows (Arm ou x86, prévia) com o script de instalação do PowerShell. |
| `website/i18n/next/faq/pt.json:7` · `faq.q3` | O que preciso além da máquina? |
| `website/i18n/next/faq/pt.json:8` · `faq.a3` | O sistema operacional que ela traz (DGX OS 7, ou Ubuntu 24.04 onde a NVIDIA oferece), Docker com o NVIDIA Container Toolkit, Python 3 e Git. No Ubuntu comum, ragon-admin host check diz o que falta. |
| `website/i18n/next/faq/pt.json:11` · `faq.q5` | Qual modelo ele roda? |
| `website/i18n/next/faq/pt.json:12` · `faq.a5` | Qwen3.8-27B, no formato de 4 bits da NVIDIA, NVFP4, servido pelo nosso próprio motor, ragon-serve, com um pequeno auxiliar de adivinhação chamado rascunhador. Escolhemos e ajustamos tudo para a GB10. Os pesos ocupam cerca de 20 GB, e enquanto roda, cerca de 38 GB da memória da máquina ficam livres. |
| `website/i18n/next/faq/ru.json:3` · `faq.q1` | Нужна ли мне GB10? |
| `website/i18n/next/faq/ru.json:4` · `faq.a1` | Да, чтобы запустить модель. Ваши остальные компьютеры — это клиенты, которые её используют: Linux (Arm или x86) и macOS с той же командой установки, а также Windows (Arm или x86, превью) с скриптом установки PowerShell. |
| `website/i18n/next/faq/ru.json:7` · `faq.q3` | Что нужно, кроме машины? |
| `website/i18n/next/faq/ru.json:8` · `faq.a3` | Операционная система, с которой она поставляется (DGX OS 7, или Ubuntu 24.04, где её предлагает NVIDIA), Docker с NVIDIA Container Toolkit, Python 3 и Git. На обычной Ubuntu ragon-admin host check покажет, чего не хватает. |
| `website/i18n/next/faq/ru.json:11` · `faq.q5` | Какую модель он запускает? |
| `website/i18n/next/faq/ru.json:12` · `faq.a5` | Qwen3.8-27B в 4-битном формате NVIDIA NVFP4, его обслуживает наш собственный движок ragon-serve, а помогает ему небольшой угадывающий помощник под названием драфтер. Всё это мы выбрали и настроили под GB10. Веса занимают около 20 GB, а во время работы около 38 GB памяти машины остаются свободными. |
| `website/i18n/next/faq/sw.json:3` · `faq.q1` | Je, ninahitaji GB10? |
| `website/i18n/next/faq/sw.json:4` · `faq.a1` | Ndiyo, kuendesha modeli. Kompyuta zako nyingine ni wateja wanaoikopa: Linux (Arm au x86) na macOS kwa amri ileile ya kusakinisha, na Windows (Arm au x86, onyesho la awali) kwa hati ya kusakinisha ya PowerShell. |
| `website/i18n/next/faq/sw.json:7` · `faq.q3` | Nahitaji nini mbali na mashine? |
| `website/i18n/next/faq/sw.json:8` · `faq.a3` | Mfumo wa uendeshaji unaokuja nao (DGX OS 7, au Ubuntu 24.04 pale NVIDIA inapoutoa), Docker pamoja na NVIDIA Container Toolkit, Python 3 na Git. Kwenye Ubuntu ya kawaida, ragon-admin host check inakuambia kinachokosekana. |
| `website/i18n/next/faq/sw.json:11` · `faq.q5` | Modeli gani inaendesha? |
| `website/i18n/next/faq/sw.json:12` · `faq.a5` | Qwen3.8-27B, katika muundo wa biti 4 wa NVIDIA NVFP4, inahudumiwa na injini yetu wenyewe, ragon-serve, pamoja na msaidizi mdogo wa kubahatisha aitwaye drafter. Tulichagua na kuirekebisha yote kwa GB10. Uzito unachukua takriban GB 20, na wakati inaendesha, takriban GB 38 ya kumbukumbu ya mashine inabaki huru. |
| `website/i18n/next/faq/te.json:3` · `faq.q1` | నాకు GB10 అవసరమా? |
| `website/i18n/next/faq/te.json:4` · `faq.a1` | అవును, మోడల్‌ను నడపడానికి. మీ ఇతర కంప్యూటర్లు దాన్ని అరువు తీసుకునే క్లయింట్లు: Linux (Arm లేదా x86) మరియు macOS ఒకే ఇన్‌స్టాల్ ఆదేశంతో, మరియు Windows (Arm లేదా x86, ప్రివ్యూ) PowerShell ఇన్‌స్టాల్ స్క్రిప్ట్తో. |
| `website/i18n/next/faq/te.json:7` · `faq.q3` | యంత్రంతో పాటు మీకు ఏమి కావాలి? |
| `website/i18n/next/faq/te.json:8` · `faq.a3` | దానితో వచ్చే ఆపరేటింగ్ సిస్టమ్ (DGX OS 7, లేదా NVIDIA అందించే చోట Ubuntu 24.04), NVIDIA Container Toolkit తో Docker, Python 3 మరియు Git. సాదా Ubuntu పై, ragon-admin host check ఏమి లేదో చెబుతుంది. |
| `website/i18n/next/faq/te.json:11` · `faq.q5` | అది ఏ మోడల్‌ను నడుపుతుంది? |
| `website/i18n/next/faq/te.json:12` · `faq.a5` | Qwen3.8-27B, NVIDIA యొక్క 4-బిట్ ఫార్మాట్ NVFP4లో, మా స్వంత ఇంజిన్ ragon-serve ద్వారా సేవ చేయబడుతుంది, drafter అనే చిన్న ఊహించే సహాయకుడితో. మేము అన్నింటినీ GB10 కోసం ఎంచుకుని ట్యూన్ చేశాము. వెయిట్‌లు సుమారు 20 GB తీసుకుంటాయి, మరియు అది నడుస్తున్నప్పుడు యంత్ర మెమరీలో సుమారు 38 GB ఖాళీగా ఉంటుంది. |
| `website/i18n/next/faq/tr.json:3` · `faq.q1` | GB10 gerekli mi? |
| `website/i18n/next/faq/tr.json:4` · `faq.a1` | Evet, modeli çalıştırmak için. Diğer bilgisayarlarınız modeli ödünç alan istemcilerdir: aynı kurulum komutuyla Linux (Arm veya x86) ve macOS, ve Windows (Arm veya x86, önizleme) PowerShell kurulum betiğiyle. |
| `website/i18n/next/faq/tr.json:7` · `faq.q3` | Makineden başka neye ihtiyacım var? |
| `website/i18n/next/faq/tr.json:8` · `faq.a3` | Makineyle gelen işletim sistemi (DGX OS 7, ya da NVIDIA'nın sunduğu yerde Ubuntu 24.04), NVIDIA Container Toolkit'li Docker, Python 3 ve Git. Düz Ubuntu'da ragon-admin host check eksik olanı size söyler. |
| `website/i18n/next/faq/tr.json:11` · `faq.q5` | Hangi modeli çalıştırır? |
| `website/i18n/next/faq/tr.json:12` · `faq.a5` | Qwen3.8-27B, NVIDIA'nın 4-bit biçimi NVFP4'te, kendi motorumuz ragon-serve tarafından sunulur; drafter adı verilen küçük bir tahmin yardımcısıyla birlikte. Hepsini GB10 için seçtik ve ayarladık. Ağırlıklar yaklaşık 20 GB yer kaplar ve çalışırken makinenin belleğinin yaklaşık 38 GB'ı boş kalır. |
| `website/i18n/next/faq/ur.json:3` · `faq.q1` | کیا مجھے GB10 چاہیے؟ |
| `website/i18n/next/faq/ur.json:4` · `faq.a1` | ہاں، ماڈل چلانے کے لیے۔ آپ کے دوسرے کمپیوٹر کلائنٹ ہیں جو اسے ادھار لیتے ہیں: Linux (Arm یا x86) اور macOS اسی انسٹالیشن کمانڈ کے ساتھ، اور Windows (Arm یا x86، پریویو) PowerShell انسٹالیشن اسکرپٹ کے ساتھ۔ |
| `website/i18n/next/faq/ur.json:7` · `faq.q3` | مشین کے علاوہ مجھے اور کیا چاہیے؟ |
| `website/i18n/next/faq/ur.json:8` · `faq.a3` | وہ آپریٹنگ سسٹم جو اس کے ساتھ آتا ہے (DGX OS 7، یا Ubuntu 24.04 جہاں NVIDIA پیش کرتا ہے)، NVIDIA Container Toolkit کے ساتھ Docker، Python 3 اور Git۔ عام Ubuntu پر، ragon-admin host check بتاتا ہے کہ کیا غائب ہے۔ |
| `website/i18n/next/faq/ur.json:11` · `faq.q5` | یہ کون سا ماڈل چلاتا ہے؟ |
| `website/i18n/next/faq/ur.json:12` · `faq.a5` | Qwen3.8-27B، NVIDIA کے 4-bit فارمیٹ NVFP4 میں، جسے ہمارا اپنا انجن ragon-serve پیش کرتا ہے، ایک چھوٹے اندازہ لگانے والے مددگار drafter کے ساتھ۔ ہم نے یہ سب GB10 کے لیے منتخب اور ترتیب دیا ہے۔ وزن تقریباً 20 GB لیتے ہیں، اور چلتے وقت مشین کی میموری کا تقریباً 38 GB خالی رہتا ہے۔ |
| `website/i18n/next/faq/vi.json:3` · `faq.q1` | Tôi có cần GB10 không? |
| `website/i18n/next/faq/vi.json:4` · `faq.a1` | Có, để chạy mô hình. Các máy tính khác của bạn là máy khách mượn nó: Linux (Arm hoặc x86) và macOS dùng cùng lệnh cài đặt, và Windows (Arm hoặc x86, bản xem trước) với script cài đặt PowerShell. |
| `website/i18n/next/faq/vi.json:7` · `faq.q3` | Ngoài máy ra tôi cần gì? |
| `website/i18n/next/faq/vi.json:8` · `faq.a3` | Hệ điều hành đi kèm (DGX OS 7, hoặc Ubuntu 24.04 ở nơi NVIDIA cung cấp), Docker với NVIDIA Container Toolkit, Python 3 và Git. Trên Ubuntu thường, ragon-admin host check cho bạn biết còn thiếu gì. |
| `website/i18n/next/faq/vi.json:11` · `faq.q5` | Nó chạy mô hình nào? |
| `website/i18n/next/faq/vi.json:12` · `faq.a5` | Qwen3.8-27B, ở định dạng 4-bit NVFP4 của NVIDIA, được phục vụ bởi động cơ riêng của chúng tôi, ragon-serve, cùng một bộ dự đoán nhỏ gọi là drafter. Chúng tôi chọn và tinh chỉnh tất cả cho GB10. Trọng số chiếm khoảng 20 GB, và khi chạy, khoảng 38 GB bộ nhớ của máy vẫn trống. |
| `website/i18n/next/faq/zh.json:3` · `faq.q1` | 我需要 GB10 吗？ |
| `website/i18n/next/faq/zh.json:4` · `faq.a1` | 需要，用于运行模型。您的其他电脑是借用它的客户端：Linux（Arm 或 x86）和 macOS 使用相同的安装命令，Windows（Arm 或 x86，预览版）则使用 PowerShell 安装脚本。 |
| `website/i18n/next/faq/zh.json:7` · `faq.q3` | 除了机器，我还需要什么？ |
| `website/i18n/next/faq/zh.json:8` · `faq.a3` | 机器自带的操作系统（DGX OS 7，或 NVIDIA 提供的 Ubuntu 24.04），配有 NVIDIA Container Toolkit 的 Docker、Python 3 和 Git。在普通 Ubuntu 上，ragon-admin host check 会告诉您缺少什么。 |
| `website/i18n/next/faq/zh.json:11` · `faq.q5` | 运行的是哪个模型？ |
| `website/i18n/next/faq/zh.json:12` · `faq.a5` | Qwen3.8-27B，采用 NVIDIA 的 4 位格式 NVFP4，由我们自己的引擎 ragon-serve 提供服务，并配有一个称为 drafter 的小型预测助手。我们为 GB10 选择并调优了全部内容。权重约占 20 GB，运行时机器约有 38 GB 内存保持空闲。 |
| `website/i18n/next/surfaces/ar.json:17` · `surfaces.remote.body` | يمكن لأجهزتك الأخرى استخدام النموذج على جهاز GB10 بعد أن تسمح لها بالعثور عليه في شبكتك المحلية. |
| `website/i18n/next/surfaces/ar.json:18` · `surfaces.remote.alt` | حاسوب محمول متصل بجهاز GB10 عبر خط |
| `website/i18n/next/surfaces/ar.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/bn.json:17` · `surfaces.remote.body` | আপনার স্থানীয় নেটওয়ার্কে খুঁজে পাওয়ার অনুমতি দিলে আপনার অন্য কম্পিউটারগুলো আপনার GB10-এর মডেল ব্যবহার করতে পারে। |
| `website/i18n/next/surfaces/bn.json:18` · `surfaces.remote.alt` | একটি লাইন দিয়ে GB10-এর সঙ্গে যুক্ত একটি ল্যাপটপ |
| `website/i18n/next/surfaces/bn.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/de.json:17` · `surfaces.remote.body` | Ihre anderen Computer können das Modell auf Ihrer GB10 nutzen, sobald Sie ihnen erlauben, sie im lokalen Netzwerk zu finden. |
| `website/i18n/next/surfaces/de.json:18` · `surfaces.remote.alt` | Ein Laptop, der über eine Leitung mit der GB10 verbunden ist |
| `website/i18n/next/surfaces/de.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/en.json:17` · `surfaces.remote.body` | Your other computers can use the model on your GB10 once you let them find it on your local network. |
| `website/i18n/next/surfaces/en.json:18` · `surfaces.remote.alt` | A laptop joined to the GB10 by a line |
| `website/i18n/next/surfaces/en.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/es.json:17` · `surfaces.remote.body` | Sus otros equipos pueden usar el modelo de su GB10 una vez que les permita encontrarla en su red local. |
| `website/i18n/next/surfaces/es.json:18` · `surfaces.remote.alt` | Un portátil unido a la GB10 mediante una línea |
| `website/i18n/next/surfaces/es.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/fr.json:17` · `surfaces.remote.body` | Vos autres ordinateurs peuvent utiliser le modèle de votre GB10 dès que vous les autorisez à le trouver sur votre réseau local. |
| `website/i18n/next/surfaces/fr.json:18` · `surfaces.remote.alt` | Un portable relié à la GB10 par une ligne |
| `website/i18n/next/surfaces/fr.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/ha.json:17` · `surfaces.remote.body` | Sauran kwamfutocinku za su iya amfani da samfurin a GB10 ɗinku da zarar kun bar su su same shi a hanyar sadarwar gida. |
| `website/i18n/next/surfaces/ha.json:18` · `surfaces.remote.alt` | Kwamfutar tafi-da-gidanka da ke haɗe da GB10 ta layi |
| `website/i18n/next/surfaces/ha.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/hi.json:17` · `surfaces.remote.body` | आपके दूसरे कंप्यूटर आपके GB10 के मॉडल का उपयोग कर सकते हैं, एक बार आप उन्हें स्थानीय नेटवर्क पर उसे ढूँढने दें। |
| `website/i18n/next/surfaces/hi.json:18` · `surfaces.remote.alt` | एक लैपटॉप जो एक रेखा से GB10 से जुड़ा है |
| `website/i18n/next/surfaces/hi.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/id.json:17` · `surfaces.remote.body` | Komputer Anda yang lain bisa memakai model di GB10 setelah Anda mengizinkannya menemukannya di jaringan lokal Anda. |
| `website/i18n/next/surfaces/id.json:18` · `surfaces.remote.alt` | Laptop yang tersambung ke GB10 lewat satu garis |
| `website/i18n/next/surfaces/id.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/ja.json:17` · `surfaces.remote.body` | 同じローカルネットワーク上で見つけることを許可すれば、他のコンピュータからも GB10 のモデルを使えます。 |
| `website/i18n/next/surfaces/ja.json:18` · `surfaces.remote.alt` | 1 本の線で GB10 につながったノートパソコン |
| `website/i18n/next/surfaces/ja.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/mr.json:17` · `surfaces.remote.body` | तुम्ही त्यांना स्थानिक नेटवर्कवर शोधू दिल्यावर, तुमचे इतर संगणक तुमच्या GB10 चे मॉडेल वापरू शकतात. |
| `website/i18n/next/surfaces/mr.json:18` · `surfaces.remote.alt` | एका रेषेने GB10 ला जोडलेला लॅपटॉप |
| `website/i18n/next/surfaces/mr.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/pcm.json:17` · `surfaces.remote.body` | Your oda computers fit use di model for your GB10 once you allow dem to find am for your local network. |
| `website/i18n/next/surfaces/pcm.json:18` · `surfaces.remote.alt` | Laptop wey dey join GB10 with one line |
| `website/i18n/next/surfaces/pcm.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/pt.json:17` · `surfaces.remote.body` | Seus outros computadores podem usar o modelo da sua GB10 assim que você permitir que o encontrem na sua rede local. |
| `website/i18n/next/surfaces/pt.json:18` · `surfaces.remote.alt` | Um notebook ligado à GB10 por uma linha |
| `website/i18n/next/surfaces/pt.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/ru.json:17` · `surfaces.remote.body` | Ваши другие компьютеры могут использовать модель на вашей GB10, как только вы разрешите им находить её в локальной сети. |
| `website/i18n/next/surfaces/ru.json:18` · `surfaces.remote.alt` | Ноутбук, подключённый к GB10 линией |
| `website/i18n/next/surfaces/ru.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/sw.json:17` · `surfaces.remote.body` | Kompyuta zako nyingine zinaweza kutumia modeli kwenye GB10 yako mara tu unapowaruhusu kuipata kwenye mtandao wako wa ndani. |
| `website/i18n/next/surfaces/sw.json:18` · `surfaces.remote.alt` | Kompyuta ndogo iliyounganishwa na GB10 kwa mstari |
| `website/i18n/next/surfaces/sw.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/te.json:17` · `surfaces.remote.body` | మీ స్థానిక నెట్‌వర్క్‌లో కనుగొనడానికి మీరు అనుమతించిన తర్వాత, మీ ఇతర కంప్యూటర్లు మీ GB10 పై మోడల్‌ను ఉపయోగించవచ్చు. |
| `website/i18n/next/surfaces/te.json:18` · `surfaces.remote.alt` | ఒక గీతతో GB10 కు కలిపిన ల్యాప్‌టాప్ |
| `website/i18n/next/surfaces/te.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/tr.json:17` · `surfaces.remote.body` | Yerel ağınızda bulmalarına izin verdiğinizde diğer bilgisayarlarınız GB10'unuzdaki modeli kullanabilir. |
| `website/i18n/next/surfaces/tr.json:18` · `surfaces.remote.alt` | Bir çizgiyle GB10'a bağlı bir dizüstü bilgisayar |
| `website/i18n/next/surfaces/tr.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/ur.json:17` · `surfaces.remote.body` | جب آپ انہیں مقامی نیٹ ورک پر ڈھونڈنے کی اجازت دیں گے تو آپ کے دوسرے کمپیوٹر آپ کے GB10 کا ماڈل استعمال کر سکتے ہیں۔ |
| `website/i18n/next/surfaces/ur.json:18` · `surfaces.remote.alt` | ایک لائن کے ذریعے GB10 سے جڑا ہوا لیپ ٹاپ |
| `website/i18n/next/surfaces/ur.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/vi.json:17` · `surfaces.remote.body` | Các máy tính khác của bạn có thể dùng mô hình trên GB10 khi bạn cho phép chúng tìm thấy nó trong mạng cục bộ. |
| `website/i18n/next/surfaces/vi.json:18` · `surfaces.remote.alt` | Một máy tính xách tay nối với GB10 bằng một đường |
| `website/i18n/next/surfaces/vi.json:20` · `surfaces.remote.server` | GB10 |
| `website/i18n/next/surfaces/zh.json:17` · `surfaces.remote.body` | 一旦您允许其他电脑在本地网络中找到它，它们就可以使用您 GB10 上的模型。 |
| `website/i18n/next/surfaces/zh.json:18` · `surfaces.remote.alt` | 一台笔记本通过一条线连接到 GB10 |
| `website/i18n/next/surfaces/zh.json:20` · `surfaces.remote.server` | GB10 |
| `website/src/definition.json:2` · `en` | Ragon is an open-source coding agent that runs entirely on a desk-side NVIDIA GB10 machine, with no cloud. |
| `website/src/definition.json:3` · `zh` | Ragon 是一个开源编程智能体，完全在桌边的 NVIDIA GB10 机器上运行，无需使用云端。 |
| `website/src/definition.json:4` · `hi` | Ragon एक ओपन-सोर्स कोडिंग एजेंट है जो पूरी तरह डेस्क के पास रखी NVIDIA GB10 मशीन पर चलता है और क्लाउड का इस्तेमाल नहीं करता। |
| `website/src/definition.json:5` · `es` | Ragon es un agente de programación de código abierto que se ejecuta íntegramente en un equipo NVIDIA GB10 junto al escritorio, sin usar la nube. |
| `website/src/definition.json:6` · `ar` | Ragon وكيل برمجة مفتوح المصدر يعمل بالكامل على جهاز NVIDIA GB10 بجانب المكتب من دون استخدام السحابة. |
| `website/src/definition.json:7` · `fr` | Ragon est un agent de programmation open source qui s’exécute entièrement sur une machine NVIDIA GB10 placée à côté du bureau, sans recourir au cloud. |
| `website/src/definition.json:8` · `bn` | Ragon একটি ওপেন সোর্স কোডিং এজেন্ট, যা ক্লাউড ব্যবহার না করে ডেস্কের পাশে রাখা NVIDIA GB10 মেশিনেই পুরোপুরি চলে। |
| `website/src/definition.json:9` · `pt` | Ragon é um agente de programação de código aberto que roda inteiramente em uma máquina NVIDIA GB10 ao lado da mesa, sem usar a nuvem. |
| `website/src/definition.json:10` · `id` | Ragon adalah agen pemrograman sumber terbuka yang berjalan sepenuhnya di mesin NVIDIA GB10 di samping meja kerja tanpa menggunakan layanan awan. |
| `website/src/definition.json:11` · `ur` | Ragon ایک اوپن سورس کوڈنگ ایجنٹ ہے جو کلاؤڈ استعمال کیے بغیر مکمل طور پر میز کے پاس رکھی NVIDIA GB10 مشین پر چلتا ہے۔ |
| `website/src/definition.json:12` · `ru` | Ragon — агент для программирования с открытым исходным кодом, который целиком работает на машине NVIDIA GB10 рядом с рабочим столом, без использования облака. |
| `website/src/definition.json:13` · `de` | Ragon ist ein Open-Source-Programmieragent, der vollständig auf einem NVIDIA GB10-Rechner neben dem Schreibtisch läuft und keine Cloud nutzt. |
| `website/src/definition.json:14` · `ja` | Ragon は、クラウドを使わず、机のそばに置いた NVIDIA GB10 マシン上だけで動作するオープンソースのコーディングエージェントです。 |
| `website/src/definition.json:15` · `pcm` | Ragon na open-source coding agent wey dey run from start to finish for NVIDIA GB10 machine wey dey beside your desk, e no dey use cloud. |
| `website/src/definition.json:16` · `mr` | Ragon हा एक मुक्त-स्रोत कोडिंग एजंट आहे जो क्लाउडचा वापर न करता डेस्कजवळ ठेवलेल्या NVIDIA GB10 मशीनवरच पूर्णपणे चालतो. |
| `website/src/definition.json:17` · `vi` | Ragon là tác nhân lập trình mã nguồn mở chạy hoàn toàn trên máy NVIDIA GB10 đặt cạnh bàn làm việc mà không sử dụng đám mây. |
| `website/src/definition.json:18` · `te` | Ragon ఒక ఓపెన్ సోర్స్ కోడింగ్ ఏజెంట్, ఇది క్లౌడ్‌ను ఉపయోగించకుండా డెస్క్ పక్కన ఉంచిన NVIDIA GB10 మెషీన్‌పైనే పూర్తిగా నడుస్తుంది. |
| `website/src/definition.json:19` · `sw` | Ragon ni ajenti wa uandishi wa msimbo mwenye msimbo huria, anayeendeshwa kikamilifu kwenye kompyuta ya NVIDIA GB10 iliyo kando ya dawati bila kutumia huduma za wingu. |
| `website/src/definition.json:20` · `ha` | Ragon wakilin rubuta lamba ne mai buɗaɗɗen lambar tushe wanda ke aiki gaba ɗaya a kan kwamfutar NVIDIA GB10 da ke gefen tebur, ba tare da amfani da sabis na girgije ba. |
| `website/src/definition.json:21` · `tr` | Ragon, bulut kullanmadan tamamen masanın yanındaki bir NVIDIA GB10 bilgisayarında çalışan açık kaynaklı bir kodlama aracısıdır. |

### A.2 Legacy front page and shared metadata

| File and line | Current wording |
| --- | --- |
| `website/i18n/ar.json:3` · `meta.description` | وكيل برمجة ومساعد محادثة وتطبيق سطح مكتب، يعمل كله على جهاز GB10 الخاص بك. بلا سحابة. بلا حساب. بلا فواتير API. بلا تتبّع. |
| `website/i18n/ar.json:5` · `meta.og_description` | وكيل برمجة ومساعد محادثة وتطبيق سطح مكتب، يعمل كله على جهاز GB10 الخاص بك. بلا سحابة. بلا حساب. بلا فواتير API. بلا تتبّع. |
| `website/i18n/ar.json:18` · `install.p02` | وكيل برمجة ومساعد محادثة وتطبيق سطح مكتب، يعمل كله على جهاز GB10 الخاص بك. بلا سحابة. بلا حساب. بلا فواتير API. بلا تتبّع. |
| `website/i18n/ar.json:22` · `install.p06` | يعمل على NVIDIA DGX Spark وعلى كل جهاز GB10. يتحقق السكربت من كل تنزيل بمقارنته بمجاميع التحقق الخاصة بالإصدار، ويعرض كل أمر sudo قبل تنفيذه. اقرأه أولًا إن شئت. |
| `website/i18n/ar.json:24` · `install.p08` | تستخدم أجهزتك الأخرى نموذج GB10 عبر الشبكة المحلية. على Mac أو جهاز Linux آخر، يثبّت الأمر نفسه أعلاه عميل ragon، ويعثر على GB10 من تلقاء نفسه. |
| `website/i18n/ar.json:27` · `install.p12` | في PowerShell. يُثبَّت دون صلاحيات المسؤول، ثم يطلب Windows مرة واحدة إعداد صندوق العزل الخاص بالوكيل. لم يُوقَّع بعد، لذا يجب إيقاف Smart App Control. اقرأ السكربت. |
| `website/i18n/ar.json:31` · `new.p02` | يجمع تطبيق سطح المكتب في Ragon بين Ask وWork في نافذة واحدة. Work منصة عمل كاملة لجلسات الوكيل: مربع كتابة يدعم الملفات والمهارات والأوامر، ولوحة مراجعة للتجهيز والتراجع والإيداع، وworktrees، وتبويبات طرفية، وشجرة ملفات وتبويبات ملفات بجانب المحادثة. على أجهزتك الأخرى يعمل عميلًا لجهاز GB10 الذي يجده على الشبكة المحلية. |
| `website/i18n/ar.json:35` · `new.p06` | على GB10، تثبّت الحزمة ragon_&lt;version&gt;_arm64.deb التطبيق ومدخل المشغّل والأمر ragon-app، مع ملف العزل الذي يحتاجه: |
| `website/i18n/ar.json:46` · `proof.p02` | ترسل وكلاء البرمجة السحابية شيفرتك المصدرية إلى خوادم غيرك. أما Ragon فلا يرسلها إلى أي مكان: النموذج يعمل على جهاز GB10 الخاص بك، ولا شيء في Ragon يتصل بجهة خارجية. لا تحليلات استخدام ولا مقاييس ولا تسجيل دخول ولا تقارير أعطال «مجهولة». لذا يصلح للشيفرة التي لا يُسمح لك برفعها: أعمال العملاء، والبيانات الخاضعة للتنظيم، والمنتجات غير المطروحة بعد. |
| `website/i18n/ar.json:62` · `why.li16` | بلا ضبط: النموذج والسياق والنوى وفك الترميز التخميني مختارة لـ GB10. |
| `website/i18n/ar.json:80` · `features.p15` | Ask وWork في نافذة واحدة، على GB10 أو Mac أو Linux أو Windows: جلسات وكيل مع موافقات ولوحة مراجعة وworktrees وتراجع. |
| `website/i18n/ar.json:102` · `machines.h201` | يعمل على كل جهاز GB10 |
| `website/i18n/ar.json:103` · `machines.p02` | تشترك في الشريحة والذاكرة الموحدة بسعة 128 GB ونظام DGX OS 7، فيغطيها كلها مثبّت واحد. يُطوَّر Ragon ويُختبر يوميًا على ASUS Ascent GX10؛ أما الباقي فتغطيه الاختبارات. |
| `website/i18n/ar.json:105` · `faq.summary02` | هل أحتاج إلى GB10؟ |
| `website/i18n/ar.json:106` · `faq.p03` | نعم، لتشغيل النموذج. أما أجهزتك الأخرى فتستخدمه عملاءً: Linux (Arm أو x86) وmacOS بأمر التثبيت نفسه، وWindows (Arm أو x86، معاينة) عبر سطر PowerShell. |
| `website/i18n/ar.json:109` · `faq.summary08` | ماذا أحتاج غير الجهاز؟ |
| `website/i18n/ar.json:110` · `faq.p09` | نظام التشغيل الذي يأتي به (DGX OS 7، أو Ubuntu 24.04 حيث يتيحه المورّد)، وDocker مع NVIDIA Container Toolkit، وPython 3 وGit. على Ubuntu العادي يخبرك ragon-admin host check بما ينقصك. |
| `website/i18n/ar.json:114` · `faq.p13` | Qwen3.8-27B بصيغة NVFP4 ذات 4 بت من NVIDIA، يقدّمه محرّكنا ragon-serve مع مسوّدة DFlash2 (ويبقى SGLang بديلًا احتياطيًا طوال إصدارات 0.9.x)، مختار ومضبوط لـ GB10. نحو 20 GB من الأوزان؛ ويبقى نحو 38 GB من ذاكرة الجهاز حرة أثناء التشغيل. |
| `website/i18n/ar.json:116` · `cta.p02` | إن كنت ترى أن الشيفرة يجب أن تبقى على المكتب الذي كُتبت عليه، فضع نجمة للمستودع: بهذا يجد أصحاب أجهزة GB10 الآخرون Ragon. |
| `website/i18n/ar.json:135` · `new.c2_p` | يقدّم ragon-serve نموذج Qwen3.8-27B على GB10 بسياق 262K، وتحصل كل عقدة على Forgejo خاص، ويعمل تطبيق Telegram المصغّر مباشرة على مستودعاتك. |
| `website/i18n/ar.json:142` · `surfaces.r3_p` | اربط JetBrains أو VS Code عبر MCP القياسي (ragon-admin mcp)، أو راسل جهاز GB10 من Signal (رسالة إلى نفسي) وTelegram (مع مساحة عمل المستودعات) وMatrix عبر Tailscale. كل جسر هاتف يبقى متوقفًا حتى تفعّله. |
| `website/i18n/bn.json:3` · `meta.description` | একটি কোডিং এজেন্ট, একটি চ্যাট অ্যাসিস্ট্যান্ট এবং একটি ডেস্কটপ অ্যাপ, সবই পুরোপুরি আপনার নিজের GB10-এ চলে। ক্লাউড নেই। অ্যাকাউন্ট নেই। API বিল নেই। টেলিমেট্রি নেই। |
| `website/i18n/bn.json:5` · `meta.og_description` | একটি কোডিং এজেন্ট, একটি চ্যাট অ্যাসিস্ট্যান্ট এবং একটি ডেস্কটপ অ্যাপ, সবই পুরোপুরি আপনার নিজের GB10-এ চলে। ক্লাউড নেই। অ্যাকাউন্ট নেই। API বিল নেই। টেলিমেট্রি নেই। |
| `website/i18n/bn.json:18` · `install.p02` | একটি কোডিং এজেন্ট, একটি চ্যাট অ্যাসিস্ট্যান্ট এবং একটি ডেস্কটপ অ্যাপ, সবই পুরোপুরি আপনার নিজের GB10-এ চলে। ক্লাউড নেই। অ্যাকাউন্ট নেই। API বিল নেই। টেলিমেট্রি নেই। |
| `website/i18n/bn.json:22` · `install.p06` | NVIDIA DGX Spark এবং প্রতিটি GB10 মেশিনে কাজ করে। স্ক্রিপ্ট প্রতিটি ডাউনলোড রিলিজের চেকসামের সঙ্গে মিলিয়ে দেখে এবং প্রতিটি sudo কমান্ড চালানোর আগে সেটি দেখিয়ে দেয়। চাইলে আগে সেটি পড়ে নিন। |
| `website/i18n/bn.json:24` · `install.p08` | আপনার অন্য কম্পিউটারগুলো লোকাল নেটওয়ার্কে GB10-এর মডেল ব্যবহার করে। Mac বা অন্য কোনো Linux মেশিনে উপরের একই কমান্ড ragon ক্লায়েন্ট ইনস্টল করে; এটি নিজেই GB10 খুঁজে নেয়। |
| `website/i18n/bn.json:27` · `install.p12` | PowerShell-এ। অ্যাডমিনিস্ট্রেটর অধিকার ছাড়াই ইনস্টল হয়, তারপর Windows একবার এজেন্টের স্যান্ডবক্স সেট করতে বলে। এখনও সাইন করা হয়নি, তাই Smart App Control বন্ধ থাকতে হবে। স্ক্রিপ্ট পড়ুন। |
| `website/i18n/bn.json:31` · `new.p02` | Ragon-এর ডেস্কটপ অ্যাপ Ask ও Work-কে একই উইন্ডোতে রাখে। Work হলো এজেন্ট সেশনের পূর্ণাঙ্গ ওয়ার্কবেঞ্চ: ফাইল, স্কিল ও কমান্ডসহ কম্পোজার, স্টেজ, রিভার্ট ও কমিট করার রিভিউ পেন, ওয়ার্কট্রি, টার্মিনাল ট্যাব, এবং থ্রেডের পাশে ফাইল ট্রি ও ফাইল ট্যাব। আপনার অন্য কম্পিউটারে এটি আপনার GB10-এর ক্লায়েন্ট হিসেবে কাজ করে এবং লোকাল নেটওয়ার্কে সেটিকে খুঁজে নেয়। |
| `website/i18n/bn.json:35` · `new.p06` | GB10-এ ragon_&lt;version&gt;_arm64.deb অ্যাপ, তার লঞ্চার এন্ট্রি ও ragon-app কমান্ড ইনস্টল করে, সঙ্গে প্রয়োজনীয় স্যান্ডবক্স প্রোফাইল: |
| `website/i18n/bn.json:46` · `proof.p02` | ক্লাউড কোডিং এজেন্ট আপনার সোর্স কোড অন্য কারও সার্ভারে পাঠায়। Ragon তা কোথাও পাঠায় না: মডেল আপনার GB10-এ চলে, আর Ragon-এর কিছুই বাইরে খবর পাঠায় না। কোনো ব্যবহার-বিশ্লেষণ নেই, মেট্রিক্স নেই, সাইন-ইন নেই, "বেনামি" ক্র্যাশ রিপোর্ট নেই। তাই যে কোড আপলোড করার অনুমতি নেই তাতেও এটি ব্যবহার করা যায়: ক্লায়েন্টের কাজ, নিয়ন্ত্রিত ডেটা, অপ্রকাশিত পণ্য। |
| `website/i18n/bn.json:62` · `why.li16` | টিউনিং লাগে না: মডেল, কনটেক্সট, কার্নেল ও স্পেকুলেটিভ ডিকোডিং GB10-এর জন্য বাছাই করা। |
| `website/i18n/bn.json:80` · `features.p15` | Ask ও Work একই উইন্ডোতে, GB10, Mac, Linux বা Windows-এ: অনুমোদনসহ এজেন্ট সেশন, রিভিউ পেন, ওয়ার্কট্রি ও আনডু। |
| `website/i18n/bn.json:102` · `machines.h201` | প্রতিটি GB10-এ চলে |
| `website/i18n/bn.json:103` · `machines.p02` | সবগুলোতে একই চিপ, 128 GB ইউনিফায়েড মেমরি ও DGX OS 7 আছে, তাই একটি ইনস্টলারই সবার জন্য যথেষ্ট। Ragon-এর উন্নয়ন ও পরীক্ষা প্রতিদিন ASUS Ascent GX10-এ হয়; বাকিগুলো টেস্ট দিয়ে যাচাই করা। |
| `website/i18n/bn.json:105` · `faq.summary02` | আমার কি GB10 লাগবে? |
| `website/i18n/bn.json:106` · `faq.p03` | হ্যাঁ, মডেল চালানোর জন্য। আপনার অন্য কম্পিউটারগুলো এর ক্লায়েন্ট হিসেবে কাজ করে: Linux (Arm বা x86) ও macOS একই ইনস্টল কমান্ডে, Windows (Arm বা x86, প্রিভিউ) PowerShell-এর লাইনে। |
| `website/i18n/bn.json:109` · `faq.summary08` | মেশিন ছাড়া আর কী লাগবে? |
| `website/i18n/bn.json:110` · `faq.p09` | মেশিনের সঙ্গে আসা OS (DGX OS 7, অথবা যেখানে বিক্রেতা দেয় সেখানে Ubuntu 24.04), NVIDIA Container Toolkit সহ Docker, Python 3 ও Git। সাধারণ Ubuntu-তে ragon-admin host check বলে দেয় কী কম আছে। |
| `website/i18n/bn.json:114` · `faq.p13` | NVIDIA-এর 4-বিট NVFP4 ফরম্যাটে Qwen3.8-27B, আমাদের ইঞ্জিন ragon-serve-এ DFlash2 ড্রাফটারসহ (0.9.x জুড়ে SGLang ফলব্যাক হিসেবে থাকে), GB10-এর জন্য বাছাই ও টিউন করা। প্রায় 20 GB ওয়েট; সার্ভ করার সময় মেশিনের প্রায় 38 GB মেমরি খালি থাকে। |
| `website/i18n/bn.json:116` · `cta.p02` | কোড যে ডেস্কে লেখা হয়েছে সেখানেই থাকা উচিত বলে মনে করলে রিপোজিটরিতে স্টার দিন: এভাবেই অন্য GB10 মালিকরা Ragon খুঁজে পান। |
| `website/i18n/bn.json:135` · `new.c2_p` | ragon-serve GB10-এ 262K কনটেক্সটে Qwen3.8-27B চালায়, প্রতিটি নোডে নিজস্ব Forgejo থাকে এবং Telegram Mini App সরাসরি আপনার রিপোজিটরিতে কাজ করে। |
| `website/i18n/bn.json:142` · `surfaces.r3_p` | stdio MCP (ragon-admin mcp) দিয়ে JetBrains বা VS Code যুক্ত করুন, অথবা Signal (Note to Self), Telegram (Mini App রিপোজিটরি ওয়ার্কবেঞ্চসহ) ও Tailscale-এ Matrix থেকে আপনার GB10-এ বার্তা পাঠান। আপনি চালু না করা পর্যন্ত প্রতিটি ফোন ব্রিজ বন্ধ থাকে। |
| `website/i18n/de.json:3` · `meta.description` | Ein Coding-Agent, ein Chat-Assistent und eine Desktop-App, die komplett auf deinem eigenen GB10 laufen. Keine Cloud. Kein Konto. Keine API-Rechnung. Keine Telemetrie. |
| `website/i18n/de.json:5` · `meta.og_description` | Ein Coding-Agent, ein Chat-Assistent und eine Desktop-App, die komplett auf deinem eigenen GB10 laufen. Keine Cloud. Kein Konto. Keine API-Rechnung. Keine Telemetrie. |
| `website/i18n/de.json:18` · `install.p02` | Ein Coding-Agent, ein Chat-Assistent und eine Desktop-App, die komplett auf deinem eigenen GB10 laufen. Keine Cloud. Kein Konto. Keine API-Rechnung. Keine Telemetrie. |
| `website/i18n/de.json:22` · `install.p06` | Läuft auf dem NVIDIA DGX Spark und jedem GB10-Rechner. Das Skript prüft jeden Download gegen die Prüfsummen des Releases und zeigt jeden sudo-Befehl an, bevor es ihn ausführt. Lies es vorher durch, wenn du magst. |
| `website/i18n/de.json:24` · `install.p08` | Deine anderen Rechner nutzen das Modell des GB10 über das lokale Netzwerk. Auf einem Mac oder einem anderen Linux-Rechner installiert derselbe Befehl von oben den Client ragon; er findet den GB10 von selbst. |
| `website/i18n/de.json:27` · `install.p12` | In PowerShell. Die Installation braucht keine Administratorrechte; danach fragt Windows einmal, ob die Sandbox des Agenten eingerichtet werden soll. Noch nicht signiert, daher muss die intelligente App-Steuerung (Smart App Control) ausgeschaltet sein. Skript lesen. |
| `website/i18n/de.json:31` · `new.p02` | Die Desktop-App von Ragon vereint Ask und Work in einem Fenster. Work ist eine vollständige Werkbank für Agentensitzungen: ein Eingabefeld mit Dateien, Skills und Befehlen, ein Review-Bereich zum Stagen, Zurücksetzen und Committen, Worktrees, Terminal-Tabs sowie Dateibaum und Datei-Tabs neben dem Thread. Auf deinen anderen Rechnern ist sie ein Client deines GB10, den sie im lokalen Netzwerk findet. |
| `website/i18n/de.json:35` · `new.p06` | Auf dem GB10 installiert ragon_&lt;version&gt;_arm64.deb die App, ihren Starter-Eintrag und den Befehl ragon-app, samt dem Sandbox-Profil, das sie braucht: |
| `website/i18n/de.json:46` · `proof.p02` | Cloud-Coding-Agenten schicken deinen Quellcode an die Server anderer. Ragon schickt ihn nirgendwohin: Das Modell läuft auf deinem GB10, und nichts an Ragon telefoniert nach Hause. Keine Nutzungsanalyse, keine Metriken, keine Anmeldung, keine „anonymen“ Absturzberichte. Damit ist es auch für Code geeignet, den du nicht hochladen darfst: Kundenprojekte, regulierte Daten, unveröffentlichte Produkte. |
| `website/i18n/de.json:62` · `why.li16` | Kein Tuning: Modell, Kontext, Kernel und spekulatives Decoding sind auf den GB10 abgestimmt. |
| `website/i18n/de.json:80` · `features.p15` | Ask und Work in einem Fenster, auf dem GB10, einem Mac, Linux oder Windows: Agentensitzungen mit Freigaben, Review-Bereich, Worktrees und Rückgängig. |
| `website/i18n/de.json:102` · `machines.h201` | Läuft auf jedem GB10 |
| `website/i18n/de.json:103` · `machines.p02` | Sie teilen sich den Chip, die 128 GB Unified Memory und DGX OS 7, deshalb deckt ein Installer alle ab. Ragon wird täglich auf dem ASUS Ascent GX10 entwickelt und getestet; die anderen sind durch Tests abgedeckt. |
| `website/i18n/de.json:105` · `faq.summary02` | Brauche ich einen GB10? |
| `website/i18n/de.json:106` · `faq.p03` | Ja, um das Modell auszuführen. Deine anderen Rechner nutzen ihn als Clients: Linux (Arm oder x86) und macOS mit demselben Installationsbefehl, Windows (Arm oder x86, Vorschau) mit der PowerShell-Zeile. |
| `website/i18n/de.json:109` · `faq.summary08` | Was brauche ich außer der Maschine? |
| `website/i18n/de.json:110` · `faq.p09` | Das mitgelieferte Betriebssystem (DGX OS 7 oder Ubuntu 24.04, wo der Hersteller es anbietet), Docker mit dem NVIDIA Container Toolkit, Python 3 und Git. Auf einem normalen Ubuntu sagt dir ragon-admin host check, was fehlt. |
| `website/i18n/de.json:114` · `faq.p13` | Qwen3.8-27B im 4-Bit-Format NVFP4 von NVIDIA, bereitgestellt von unserer Engine ragon-serve mit einem DFlash2-Drafter (SGLang bleibt in 0.9.x der Fallback), für den GB10 ausgewählt und abgestimmt. Etwa 20 GB Gewichte; rund 38 GB des Maschinenspeichers bleiben frei, während es läuft. |
| `website/i18n/de.json:116` · `cta.p02` | Wenn du glaubst, dass Code auf dem Schreibtisch bleiben sollte, an dem er entstanden ist, gib dem Repository einen Stern: So finden andere GB10-Besitzer Ragon. |
| `website/i18n/de.json:135` · `new.c2_p` | ragon-serve bedient Qwen3.8-27B auf dem GB10 mit 262K Kontext, jeder Node erhält ein privates Forgejo und die Telegram Mini App arbeitet direkt auf deinen Repositories. |
| `website/i18n/de.json:142` · `surfaces.r3_p` | Verbinde JetBrains oder VS Code über stdio-MCP (ragon-admin mcp) oder schreibe deinem GB10 über Signal (Notiz an mich), Telegram (mit Mini-App-Werkbank) und Matrix über Tailscale. Jede Telefonbrücke bleibt aus, bis du sie einschaltest. |
| `website/i18n/en.json:3` · `meta.description` | Ragon is a coding helper, a chat assistant and a desktop app, and all of it runs on your own GB10. Nothing is sent to a cloud. There is no account, no bill for each use, and no tracking. |
| `website/i18n/en.json:5` · `meta.og_description` | Ragon is a coding helper, a chat assistant and a desktop app, and all of it runs on your own GB10. Nothing is sent to a cloud. There is no account, no bill for each use, and no tracking. |
| `website/i18n/en.json:18` · `install.p02` | Ragon is a coding helper, a chat assistant and a desktop app, and all of it runs on your own GB10. Nothing is sent to a cloud. There is no account, no bill for each use, and no tracking. |
| `website/i18n/en.json:22` · `install.p06` | This works on the NVIDIA DGX Spark and on every other GB10 machine. The script checks each download against the release's checksums, and shows you each sudo command before it runs it. You can read the script first. |
| `website/i18n/en.json:24` · `install.p08` | Your other computers borrow the GB10's model over your home or office network. On a Mac or another Linux machine, the same command installs ragon, the part you type into. It finds the GB10 by itself. |
| `website/i18n/en.json:27` · `install.p12` | Type this in PowerShell. It needs no administrator rights. Windows then asks you once to set up a walled-off place where the helper runs commands. The installer is not signed yet, so Smart App Control must be off. Read the script. |
| `website/i18n/en.json:31` · `new.p02` | The desktop app puts both ways of using Ragon in one window: Ask, where you put questions, and Work, where the helper edits your code. Work has a box to type tasks in (you can attach files, skills and commands), a pane to look over changes before you keep or undo them, separate working copies of your code (worktrees), terminal tabs, and a file tree beside the conversation. On your other computers the app talks to your GB10, which it finds on your network. |
| `website/i18n/en.json:35` · `new.p06` | On the GB10, the file ragon_&lt;version&gt;_arm64.deb installs the app, its menu entry and the ragon-app command, along with the sandbox profile it needs. (A sandbox is a closed room for running commands, so they can't touch the rest of the machine.) |
| `website/i18n/en.json:46` · `proof.p02` | A cloud coding helper sends your source code to computers that belong to someone else. Ragon sends it nowhere. The model runs on your GB10, and nothing in Ragon calls home: no usage counts, no measurements, no sign-in, not even "anonymous" crash reports. So you can use it on code you are not allowed to upload, such as a client's work, protected data or a product not yet released. |
| `website/i18n/en.json:62` · `why.li16` | No tuning: we chose the model, the memory size, the low-level code and the speculative decoding for the GB10. |
| `website/i18n/en.json:80` · `features.p15` | Ask and Work in one window, on the GB10, a Mac, Linux or Windows. The helper's sessions ask your approval, and there is a pane for reviewing changes, separate working copies, and undo. |
| `website/i18n/en.json:102` · `machines.h201` | Runs on every GB10 |
| `website/i18n/en.json:103` · `machines.p02` | All of them have the same chip, the same 128 GB of memory shared by the processor and the graphics, and DGX OS 7, so one installer covers them. We develop and test Ragon every day on the ASUS Ascent GX10. The others are covered by our automated tests, but we don't run them by hand. |
| `website/i18n/en.json:105` · `faq.summary02` | Do I need a GB10? |
| `website/i18n/en.json:106` · `faq.p03` | Yes, to run the model. Your other computers are clients that borrow it: Linux (Arm or x86) and macOS with the same install command, and Windows (Arm or x86, preview) with the PowerShell line. |
| `website/i18n/en.json:109` · `faq.summary08` | What do I need besides the machine? |
| `website/i18n/en.json:110` · `faq.p09` | The operating system it comes with (DGX OS 7, or Ubuntu 24.04 where NVIDIA offers it), Docker with the NVIDIA Container Toolkit, Python 3 and Git. On plain Ubuntu, ragon-admin host check tells you what is missing. |
| `website/i18n/en.json:114` · `faq.p13` | Qwen3.8-27B, in NVIDIA's 4-bit format called NVFP4, served by our own engine, ragon-serve, with a small guessing helper called a DFlash2 drafter; SGLang stays as the fallback through 0.9.x. We chose and tuned all of it for the GB10. The weights take about 20 GB, and while it runs, about 38 GB of the machine's memory stays free. |
| `website/i18n/en.json:116` · `cta.p02` | If you think code should stay on the desk where it was written, star the repository on GitHub. That is how other GB10 owners find Ragon. |
| `website/i18n/en.json:135` · `new.c2_p` | ragon-serve runs Qwen3.8-27B on the GB10 with a 262K-token memory. Every node gets its own private Forgejo (a place to keep git repositories), and the Telegram Mini App works directly on your repositories. |
| `website/i18n/en.json:142` · `surfaces.r3_p` | You can connect JetBrains or VS Code through stdio MCP (ragon-admin mcp). You can also send messages to your GB10 from Signal (to yourself, in Note to Self), from Telegram (with the Mini App for working on repositories), and from Matrix over Tailscale. Every phone link is off until you turn it on. Signal is end-to-end encrypted, and Matrix runs on a server of your own. Telegram messages pass through Telegram's servers unencrypted, so use it only for things you would not mind sharing that way. |
| `website/i18n/es.json:3` · `meta.description` | Un agente de programación, un asistente de chat y una app de escritorio, todo funcionando en tu propio GB10. Sin nube. Sin cuenta. Sin factura de API. Sin telemetría. |
| `website/i18n/es.json:5` · `meta.og_description` | Un agente de programación, un asistente de chat y una app de escritorio, todo funcionando en tu propio GB10. Sin nube. Sin cuenta. Sin factura de API. Sin telemetría. |
| `website/i18n/es.json:18` · `install.p02` | Un agente de programación, un asistente de chat y una app de escritorio, todo funcionando en tu propio GB10. Sin nube. Sin cuenta. Sin factura de API. Sin telemetría. |
| `website/i18n/es.json:22` · `install.p06` | Funciona en el NVIDIA DGX Spark y en cualquier máquina GB10. El script verifica cada descarga con las sumas de comprobación de la versión e imprime cada comando sudo antes de ejecutarlo. Léelo antes si quieres. |
| `website/i18n/es.json:24` · `install.p08` | Tus otros equipos usan el modelo del GB10 a través de la red local. En un Mac o en otra máquina Linux, el mismo comando de arriba instala el cliente ragon, que encuentra el GB10 por sí solo. |
| `website/i18n/es.json:27` · `install.p12` | En PowerShell. Se instala sin permisos de administrador y después Windows pide una vez configurar el sandbox del agente. Aún sin firmar, así que Smart App Control debe estar desactivado. Lee el script. |
| `website/i18n/es.json:31` · `new.p02` | La app de escritorio de Ragon reúne Ask y Work en una sola ventana. Work es un banco de trabajo completo para sesiones de agente: un editor con archivos, skills y comandos, un panel de revisión para preparar, revertir y confirmar cambios, worktrees, pestañas de terminal y un árbol de archivos con pestañas de archivo junto al hilo. En tus otros equipos es un cliente de tu GB10, que encuentra en la red local. |
| `website/i18n/es.json:35` · `new.p06` | En el GB10, ragon_&lt;version&gt;_arm64.deb instala la app, su entrada de lanzador y el comando ragon-app, con el perfil de sandbox que necesita: |
| `website/i18n/es.json:46` · `proof.p02` | Los agentes de programación en la nube envían tu código fuente a los servidores de otra empresa. Ragon no lo envía a ninguna parte: el modelo corre en tu GB10 y nada en Ragon contacta con el exterior. Sin analíticas de uso, sin métricas, sin inicio de sesión, sin informes de fallos «anónimos». Eso lo hace utilizable con código que no tienes permitido subir: trabajo de clientes, datos regulados, productos sin lanzar. |
| `website/i18n/es.json:62` · `why.li16` | Sin ajustes: el modelo, el contexto, los kernels y la decodificación especulativa están elegidos para el GB10. |
| `website/i18n/es.json:80` · `features.p15` | Ask y Work en una sola ventana, en el GB10, un Mac, Linux o Windows: sesiones de agente con aprobaciones, panel de revisión, worktrees y deshacer. |
| `website/i18n/es.json:102` · `machines.h201` | Funciona en cualquier GB10 |
| `website/i18n/es.json:103` · `machines.p02` | Comparten el chip, los 128 GB de memoria unificada y DGX OS 7, así que un solo instalador sirve para todos. Ragon se desarrolla y se prueba a diario en el ASUS Ascent GX10; los demás están cubiertos por pruebas. |
| `website/i18n/es.json:105` · `faq.summary02` | ¿Necesito un GB10? |
| `website/i18n/es.json:106` · `faq.p03` | Sí, para ejecutar el modelo. Tus otros equipos lo usan como clientes: Linux (Arm o x86) y macOS con el mismo comando de instalación, y Windows (Arm o x86, preview) con la línea de PowerShell. |
| `website/i18n/es.json:109` · `faq.summary08` | ¿Qué necesito aparte de la máquina? |
| `website/i18n/es.json:110` · `faq.p09` | El sistema operativo con el que viene (DGX OS 7, o Ubuntu 24.04 donde el fabricante lo ofrece), Docker con el NVIDIA Container Toolkit, Python 3 y Git. En un Ubuntu normal, ragon-admin host check te dice qué falta. |
| `website/i18n/es.json:114` · `faq.p13` | Qwen3.8-27B en el formato NVFP4 de 4 bits de NVIDIA, servido por nuestro motor ragon-serve con un drafter DFlash2 (SGLang sigue como alternativa durante toda la 0.9.x), elegido y ajustado para el GB10. Unos 20 GB de pesos; mientras sirve, quedan libres unos 38 GB de la memoria de la máquina. |
| `website/i18n/es.json:116` · `cta.p02` | Si crees que el código debe quedarse en el escritorio donde se escribió, dale una estrella al repositorio: así otros dueños de un GB10 encuentran Ragon. |
| `website/i18n/es.json:135` · `new.c2_p` | ragon-serve sirve Qwen3.8-27B en el GB10 con 262K de contexto, cada nodo incluye un Forgejo privado y la Mini App de Telegram trabaja directamente en tus repositorios. |
| `website/i18n/es.json:142` · `surfaces.r3_p` | Conecta JetBrains o VS Code por stdio MCP (ragon-admin mcp), o envía mensajes a tu GB10 desde Signal (Nota personal), Telegram (con el banco de trabajo de repositorios en la Mini App) y Matrix sobre Tailscale. Cada puente móvil permanece apagado hasta que lo activas. |
| `website/i18n/fr.json:3` · `meta.description` | Un agent de programmation, un assistant de chat et une application de bureau, qui tournent entièrement sur votre propre GB10. Pas de cloud. Pas de compte. Pas de facture d'API. Pas de télémétrie. |
| `website/i18n/fr.json:5` · `meta.og_description` | Un agent de programmation, un assistant de chat et une application de bureau, qui tournent entièrement sur votre propre GB10. Pas de cloud. Pas de compte. Pas de facture d'API. Pas de télémétrie. |
| `website/i18n/fr.json:18` · `install.p02` | Un agent de programmation, un assistant de chat et une application de bureau, qui tournent entièrement sur votre propre GB10. Pas de cloud. Pas de compte. Pas de facture d'API. Pas de télémétrie. |
| `website/i18n/fr.json:22` · `install.p06` | Fonctionne sur le NVIDIA DGX Spark et sur toute machine GB10. Le script vérifie chaque téléchargement avec les sommes de contrôle de la version et affiche chaque commande sudo avant de l'exécuter. Lisez-le d'abord si vous le souhaitez. |
| `website/i18n/fr.json:24` · `install.p08` | Vos autres ordinateurs utilisent le modèle du GB10 via le réseau local. Sur un Mac ou une autre machine Linux, la même commande ci-dessus installe le client ragon, qui trouve le GB10 tout seul. |
| `website/i18n/fr.json:27` · `install.p12` | Dans PowerShell. L'installation se fait sans droits d'administrateur, puis Windows demande une fois de configurer le bac à sable de l'agent. Pas encore signé : Smart App Control doit être désactivé. Lisez le script. |
| `website/i18n/fr.json:31` · `new.p02` | L'application de bureau de Ragon réunit Ask et Work dans une seule fenêtre. Work est un véritable établi pour les sessions d'agent : un compositeur avec fichiers, skills et commandes, un volet de revue pour indexer, annuler et valider, des worktrees, des onglets de terminal, ainsi qu'une arborescence et des onglets de fichiers à côté de la conversation. Sur vos autres ordinateurs, c'est un client de votre GB10, qu'elle trouve sur le réseau local. |
| `website/i18n/fr.json:35` · `new.p06` | Sur le GB10, ragon_&lt;version&gt;_arm64.deb installe l'application, son entrée de lanceur et la commande ragon-app, avec le profil de bac à sable dont elle a besoin : |
| `website/i18n/fr.json:46` · `proof.p02` | Les agents de programmation dans le cloud envoient votre code source sur les serveurs d'un tiers. Ragon ne l'envoie nulle part : le modèle tourne sur votre GB10, et rien dans Ragon ne contacte l'extérieur. Pas de statistiques d'usage, pas de métriques, pas de connexion, pas de rapports de plantage « anonymes ». Il devient ainsi utilisable pour du code que vous n'avez pas le droit d'envoyer : travail pour des clients, données réglementées, produits non sortis. |
| `website/i18n/fr.json:62` · `why.li16` | Aucun réglage : le modèle, le contexte, les kernels et le décodage spéculatif sont choisis pour le GB10. |
| `website/i18n/fr.json:80` · `features.p15` | Ask et Work dans une seule fenêtre, sur le GB10, un Mac, Linux ou Windows : sessions d'agent avec approbations, volet de revue, worktrees et annulation. |
| `website/i18n/fr.json:102` · `machines.h201` | Fonctionne sur tout GB10 |
| `website/i18n/fr.json:103` · `machines.p02` | Ils partagent la même puce, les 128 Go de mémoire unifiée et DGX OS 7 : un seul installeur les couvre tous. Ragon est développé et testé chaque jour sur l'ASUS Ascent GX10 ; les autres sont couverts par des tests. |
| `website/i18n/fr.json:105` · `faq.summary02` | Ai-je besoin d'un GB10 ? |
| `website/i18n/fr.json:106` · `faq.p03` | Oui, pour faire tourner le modèle. Vos autres ordinateurs l'utilisent comme clients : Linux (Arm ou x86) et macOS avec la même commande d'installation, Windows (Arm ou x86, preview) avec la ligne PowerShell. |
| `website/i18n/fr.json:109` · `faq.summary08` | De quoi ai-je besoin en plus de la machine ? |
| `website/i18n/fr.json:110` · `faq.p09` | Du système livré avec elle (DGX OS 7, ou Ubuntu 24.04 là où le constructeur le propose), de Docker avec le NVIDIA Container Toolkit, de Python 3 et de Git. Sur un Ubuntu ordinaire, ragon-admin host check vous dit ce qui manque. |
| `website/i18n/fr.json:114` · `faq.p13` | Qwen3.8-27B au format NVFP4 4 bits de NVIDIA, servi par notre moteur ragon-serve avec un drafter DFlash2 (SGLang reste la solution de repli pendant toute la 0.9.x), choisi et réglé pour le GB10. Environ 20 Go de poids ; il reste environ 38 Go de mémoire libres sur la machine pendant le service. |
| `website/i18n/fr.json:116` · `cta.p02` | Si vous pensez que le code doit rester sur le bureau où il a été écrit, mettez une étoile au dépôt : c'est ainsi que les autres propriétaires de GB10 découvrent Ragon. |
| `website/i18n/fr.json:135` · `new.c2_p` | ragon-serve sert Qwen3.8-27B sur GB10 avec 262K de contexte, chaque nœud dispose d'un Forgejo privé et la Mini App Telegram travaille directement sur vos dépôts. |
| `website/i18n/fr.json:142` · `surfaces.r3_p` | Connectez JetBrains ou VS Code via stdio MCP (ragon-admin mcp), ou écrivez à votre GB10 depuis Signal (Note à soi-même), Telegram (avec l'atelier de dépôts Mini App) et Matrix sur Tailscale. Chaque pont téléphonique reste éteint tant que vous ne l'activez pas. |
| `website/i18n/ha.json:3` · `meta.description` | Wakilin rubuta lamba, mataimakin tattaunawa da manhajar desktop, duk suna aiki gaba ɗaya a kan GB10 ɗinka. Babu cloud. Babu asusu. Babu kuɗin API. Babu telemetry. |
| `website/i18n/ha.json:5` · `meta.og_description` | Wakilin rubuta lamba, mataimakin tattaunawa da manhajar desktop, duk suna aiki gaba ɗaya a kan GB10 ɗinka. Babu cloud. Babu asusu. Babu kuɗin API. Babu telemetry. |
| `website/i18n/ha.json:18` · `install.p02` | Wakilin rubuta lamba, mataimakin tattaunawa da manhajar desktop, duk suna aiki gaba ɗaya a kan GB10 ɗinka. Babu cloud. Babu asusu. Babu kuɗin API. Babu telemetry. |
| `website/i18n/ha.json:22` · `install.p06` | Yana aiki a kan NVIDIA DGX Spark da kowace na'urar GB10. Script ɗin yana tabbatar da kowane saukewa da checksums na fitowar, kuma yana nuna kowane umarnin sudo kafin ya gudanar da shi. Karanta shi tukuna idan kana so. |
| `website/i18n/ha.json:24` · `install.p08` | Sauran kwamfutocinka suna amfani da samfurin GB10 ta hanyar cibiyar sadarwa ta gida. A kan Mac ko wata na'urar Linux, umarnin da ke sama iri ɗaya yana shigar da client ɗin ragon; yana gano GB10 da kansa. |
| `website/i18n/ha.json:27` · `install.p12` | A cikin PowerShell. Yana shigarwa ba tare da haƙƙin mai gudanarwa ba, sannan Windows ta tambaya sau ɗaya don kafa sandbox ɗin wakilin. Ba a sa hannu a kai ba tukuna, don haka dole a kashe Smart App Control. Karanta script ɗin. |
| `website/i18n/ha.json:31` · `new.p02` | Manhajar desktop ta Ragon tana haɗa Ask da Work a taga ɗaya. Work cikakken wurin aiki ne na zaman wakili: composer mai fayiloli, skills da umarni, allon review don stage, mayarwa da commit, worktrees, shafukan terminal, da itacen fayiloli da shafukan fayiloli kusa da thread. A sauran kwamfutocinka client ne na GB10 ɗinka, wanda yake ganowa a cibiyar sadarwa ta gida. |
| `website/i18n/ha.json:35` · `new.p06` | A kan GB10, ragon_&lt;version&gt;_arm64.deb yana shigar da manhajar, mazauninta a menu na farawa da umarnin ragon-app, tare da tsarin sandbox profile da take buƙata: |
| `website/i18n/ha.json:46` · `proof.p02` | Wakilan rubuta lamba na cloud suna aika lambar tushenka zuwa sabar wasu. Ragon ba ya aika ta ko'ina: samfurin yana aiki a GB10 ɗinka, kuma babu abin da ke cikin Ragon da ke tuntuɓar waje. Babu nazarin amfani, babu metrics, babu shiga da asusu, babu rahotannin tsayawar manhaja (crash reports) na "ɓoyayyen suna". Wannan yana sa a iya amfani da shi ga lambar da ba a yarda ka ɗora ba: aikin abokin ciniki, bayanan da doka ke sarrafawa, kayayyakin da ba a fitar ba. |
| `website/i18n/ha.json:62` · `why.li16` | Babu tuning: an zaɓi samfuri, mahallin rubutu, kernels da speculative decoding don GB10. |
| `website/i18n/ha.json:80` · `features.p15` | Ask da Work a taga ɗaya, a kan GB10, Mac, Linux ko Windows: zaman wakili da amincewa, allon review, worktrees da soke aiki. |
| `website/i18n/ha.json:102` · `machines.h201` | Yana aiki a kowane GB10 |
| `website/i18n/ha.json:103` · `machines.p02` | Suna raba chip ɗaya, unified memory na 128 GB da DGX OS 7, don haka na'urar shigarwa ɗaya tana rufe su duka. Ana haɓaka Ragon kuma a gwada shi kullum a ASUS Ascent GX10; gwaje-gwaje suna rufe sauran. |
| `website/i18n/ha.json:105` · `faq.summary02` | Shin ina buƙatar GB10? |
| `website/i18n/ha.json:106` · `faq.p03` | Eh, don gudanar da samfurin. Sauran kwamfutocinka suna amfani da shi a matsayin clients: Linux (Arm ko x86) da macOS da umarnin shigarwa iri ɗaya, Windows (Arm ko x86, samfoti) da layin PowerShell. |
| `website/i18n/ha.json:109` · `faq.summary08` | Me nake buƙata baya ga na'urar? |
| `website/i18n/ha.json:110` · `faq.p09` | Tsarin aiki da take zuwa da shi (DGX OS 7, ko Ubuntu 24.04 inda mai samarwa ke bayarwa), Docker tare da NVIDIA Container Toolkit, Python 3 da Git. A Ubuntu na yau da kullum, ragon-admin host check yana gaya maka abin da babu. |
| `website/i18n/ha.json:114` · `faq.p13` | Qwen3.8-27B a tsarin NVFP4 na 4-bit na NVIDIA, injinmu ragon-serve ke bayarwa tare da drafter na DFlash2 (SGLang ya kasance madadin a duk tsawon 0.9.x), an zaɓa kuma an daidaita shi don GB10. Weights kusan 20 GB; kusan 38 GB na memory ɗin na'urar yana ragewa a fili yayin da yake aiki. |
| `website/i18n/ha.json:116` · `cta.p02` | Idan ka yi imanin lamba ya kamata ta zauna a teburin da aka rubuta ta, ka yi wa repository tauraro: haka sauran masu GB10 ke gano Ragon. |
| `website/i18n/ha.json:135` · `new.c2_p` | ragon-serve yana gudanar da Qwen3.8-27B a kan GB10 da mahallin 262K, kowane node yana samun Forgejo mai zaman kansa, kuma Telegram Mini App yana aiki kai tsaye a kan ma'adananka. |
| `website/i18n/ha.json:142` · `surfaces.r3_p` | Haɗa JetBrains ko VS Code ta stdio MCP (ragon-admin mcp), ko aika saƙo zuwa GB10 ɗinka daga Signal (Note to Self), Telegram (tare da Mini App) da Matrix ta Tailscale. Kowace hanyar waya tana kashe har sai ka kunna ta. |
| `website/i18n/hi.json:3` · `meta.description` | एक कोडिंग एजेंट, एक चैट असिस्टेंट और एक डेस्कटॉप ऐप, जो पूरी तरह आपके अपने GB10 पर चलते हैं। न क्लाउड। न अकाउंट। न API बिल। न टेलीमेट्री। |
| `website/i18n/hi.json:5` · `meta.og_description` | एक कोडिंग एजेंट, एक चैट असिस्टेंट और एक डेस्कटॉप ऐप, जो पूरी तरह आपके अपने GB10 पर चलते हैं। न क्लाउड। न अकाउंट। न API बिल। न टेलीमेट्री। |
| `website/i18n/hi.json:18` · `install.p02` | एक कोडिंग एजेंट, एक चैट असिस्टेंट और एक डेस्कटॉप ऐप, जो पूरी तरह आपके अपने GB10 पर चलते हैं। न क्लाउड। न अकाउंट। न API बिल। न टेलीमेट्री। |
| `website/i18n/hi.json:22` · `install.p06` | NVIDIA DGX Spark और हर GB10 मशीन पर चलता है। स्क्रिप्ट हर डाउनलोड को रिलीज़ के चेकसम से जाँचती है और हर sudo कमांड चलाने से पहले उसे दिखा देती है। चाहें तो पहले उसे पढ़ लें। |
| `website/i18n/hi.json:24` · `install.p08` | आपके बाकी कंप्यूटर लोकल नेटवर्क पर GB10 के मॉडल का इस्तेमाल करते हैं। Mac या किसी दूसरी Linux मशीन पर ऊपर वाली वही कमांड ragon क्लाइंट इंस्टॉल करती है; वह GB10 को खुद ढूँढ लेता है। |
| `website/i18n/hi.json:27` · `install.p12` | PowerShell में। यह एडमिनिस्ट्रेटर अधिकार के बिना इंस्टॉल होता है, फिर Windows एक बार एजेंट का सैंडबॉक्स सेट करने को कहता है। अभी साइन नहीं किया गया है, इसलिए Smart App Control बंद होना चाहिए। स्क्रिप्ट पढ़ें। |
| `website/i18n/hi.json:31` · `new.p02` | Ragon का डेस्कटॉप ऐप Ask और Work को एक ही विंडो में रखता है। Work एजेंट सेशनों के लिए पूरा वर्कबेंच है: फ़ाइलों, स्किल और कमांड वाला कम्पोज़र, स्टेज, रिवर्ट और कमिट करने के लिए रिव्यू पेन, वर्कट्री, टर्मिनल टैब, और थ्रेड के साथ फ़ाइल ट्री और फ़ाइल टैब। आपके दूसरे कंप्यूटरों पर यह आपके GB10 का क्लाइंट है, जिसे वह लोकल नेटवर्क पर ढूँढ लेता है। |
| `website/i18n/hi.json:35` · `new.p06` | GB10 पर ragon_&lt;version&gt;_arm64.deb ऐप, उसकी लॉन्चर एंट्री और ragon-app कमांड इंस्टॉल करता है, साथ में उसके लिए ज़रूरी सैंडबॉक्स प्रोफ़ाइल: |
| `website/i18n/hi.json:46` · `proof.p02` | क्लाउड कोडिंग एजेंट आपका सोर्स कोड किसी और के सर्वर पर भेजते हैं। Ragon उसे कहीं नहीं भेजता: मॉडल आपके GB10 पर चलता है, और Ragon में कुछ भी बाहर किसी सर्वर से संपर्क नहीं करता। कोई उपयोग विश्लेषण नहीं, कोई मेट्रिक्स नहीं, कोई साइन-इन नहीं, कोई "अनाम" क्रैश रिपोर्ट नहीं। इसलिए इसे उस कोड पर इस्तेमाल किया जा सकता है जिसे अपलोड करने की अनुमति नहीं: क्लाइंट का काम, नियंत्रित डेटा, अप्रकाशित उत्पाद। |
| `website/i18n/hi.json:62` · `why.li16` | कोई ट्यूनिंग नहीं: मॉडल, कॉन्टेक्स्ट, कर्नेल और स्पेकुलेटिव डिकोडिंग GB10 के लिए चुने गए हैं। |
| `website/i18n/hi.json:80` · `features.p15` | Ask और Work एक विंडो में, GB10, Mac, Linux या Windows पर: अनुमोदन वाले एजेंट सेशन, रिव्यू पेन, वर्कट्री और अनडू। |
| `website/i18n/hi.json:102` · `machines.h201` | हर GB10 पर चलता है |
| `website/i18n/hi.json:103` · `machines.p02` | इन सबमें वही चिप, 128 GB यूनिफ़ाइड मेमोरी और DGX OS 7 है, इसलिए एक ही इंस्टॉलर सब पर काम करता है। Ragon का रोज़ विकास और परीक्षण ASUS Ascent GX10 पर होता है; बाकी पर टेस्ट से जाँच होती है। |
| `website/i18n/hi.json:105` · `faq.summary02` | क्या मुझे GB10 चाहिए? |
| `website/i18n/hi.json:106` · `faq.p03` | हाँ, मॉडल चलाने के लिए। आपके बाकी कंप्यूटर इसके क्लाइंट की तरह चलते हैं: Linux (Arm या x86) और macOS उसी इंस्टॉल कमांड से, Windows (Arm या x86, प्रीव्यू) PowerShell की लाइन से। |
| `website/i18n/hi.json:109` · `faq.summary08` | मशीन के अलावा मुझे क्या चाहिए? |
| `website/i18n/hi.json:110` · `faq.p09` | उसके साथ आने वाला OS (DGX OS 7, या Ubuntu 24.04 जहाँ विक्रेता देता है), NVIDIA Container Toolkit के साथ Docker, Python 3 और Git। सादे Ubuntu पर ragon-admin host check बता देता है कि क्या कम है। |
| `website/i18n/hi.json:114` · `faq.p13` | NVIDIA के 4-बिट NVFP4 फ़ॉर्मैट में Qwen3.8-27B, हमारे इंजन ragon-serve पर DFlash2 ड्राफ़्टर के साथ (पूरे 0.9.x में SGLang फ़ॉलबैक के रूप में रहता है), GB10 के लिए चुना और ट्यून किया हुआ। करीब 20 GB के वेट्स; चलते समय मशीन की लगभग 38 GB मेमोरी खाली रहती है। |
| `website/i18n/hi.json:116` · `cta.p02` | अगर आप मानते हैं कि कोड को उसी डेस्क पर रहना चाहिए जहाँ वह लिखा गया, तो रिपॉज़िटरी को स्टार करें: इसी तरह दूसरे GB10 मालिकों को Ragon मिलता है। |
| `website/i18n/hi.json:135` · `new.c2_p` | ragon-serve GB10 पर 262K कॉन्टेक्स्ट के साथ Qwen3.8-27B चलाता है, हर नोड को निजी Forgejo मिलता है, और Telegram Mini App सीधे आपकी रिपॉज़िटरी पर काम करता है। |
| `website/i18n/hi.json:142` · `surfaces.r3_p` | stdio MCP (ragon-admin mcp) के ज़रिए JetBrains या VS Code जोड़ें, या Signal (Note to Self), Telegram (Mini App रिपॉज़िटरी वर्कबेंच सहित) और Tailscale पर Matrix से अपने GB10 को संदेश भेजें। हर फ़ोन ब्रिज तब तक बंद रहता है जब तक आप उसे चालू नहीं करते। |
| `website/i18n/id.json:3` · `meta.description` | Agen coding, asisten obrolan, dan aplikasi desktop, berjalan sepenuhnya di GB10 milik Anda sendiri. Tanpa cloud. Tanpa akun. Tanpa tagihan API. Tanpa telemetri. |
| `website/i18n/id.json:5` · `meta.og_description` | Agen coding, asisten obrolan, dan aplikasi desktop, berjalan sepenuhnya di GB10 milik Anda sendiri. Tanpa cloud. Tanpa akun. Tanpa tagihan API. Tanpa telemetri. |
| `website/i18n/id.json:18` · `install.p02` | Agen coding, asisten obrolan, dan aplikasi desktop, berjalan sepenuhnya di GB10 milik Anda sendiri. Tanpa cloud. Tanpa akun. Tanpa tagihan API. Tanpa telemetri. |
| `website/i18n/id.json:22` · `install.p06` | Berjalan di NVIDIA DGX Spark dan semua mesin GB10. Skrip memverifikasi setiap unduhan dengan checksum rilis dan menampilkan setiap perintah sudo sebelum menjalankannya. Baca dulu kalau Anda mau. |
| `website/i18n/id.json:24` · `install.p08` | Komputer Anda yang lain memakai model di GB10 lewat jaringan lokal. Di Mac atau mesin Linux lain, perintah yang sama di atas memasang klien ragon; klien ini menemukan GB10 secara otomatis. |
| `website/i18n/id.json:27` · `install.p12` | Di PowerShell. Dipasang tanpa hak administrator, lalu Windows meminta satu kali untuk menyiapkan sandbox agen. Belum ditandatangani secara digital, jadi Smart App Control harus nonaktif. Baca skripnya. |
| `website/i18n/id.json:31` · `new.p02` | Aplikasi desktop Ragon menyatukan Ask dan Work dalam satu jendela. Work adalah meja kerja lengkap untuk sesi agen: composer dengan file, skill, dan perintah, panel review untuk stage, revert, dan commit, worktree, tab terminal, serta pohon file dan tab file di samping thread. Di komputer Anda yang lain, aplikasi ini menjadi klien GB10 Anda, yang ditemukannya di jaringan lokal. |
| `website/i18n/id.json:35` · `new.p06` | Di GB10, ragon_&lt;version&gt;_arm64.deb memasang aplikasi, entri peluncurnya, dan perintah ragon-app, beserta profil sandbox yang dibutuhkan: |
| `website/i18n/id.json:46` · `proof.p02` | Agen coding cloud mengirim kode sumber Anda ke server milik pihak lain. Ragon tidak mengirimnya ke mana pun: model berjalan di GB10 Anda, dan tidak ada bagian Ragon yang menghubungi pihak luar. Tanpa analitik penggunaan, tanpa metrik, tanpa sign-in, tanpa laporan crash "anonim". Itu membuatnya bisa dipakai untuk kode yang tidak boleh Anda unggah: pekerjaan klien, data yang diatur regulasi, produk yang belum dirilis. |
| `website/i18n/id.json:62` · `why.li16` | Tanpa tuning: model, konteks, kernel, dan speculative decoding dipilih untuk GB10. |
| `website/i18n/id.json:80` · `features.p15` | Ask dan Work dalam satu jendela, di GB10, Mac, Linux, atau Windows: sesi agen dengan persetujuan, panel review, worktree, dan undo. |
| `website/i18n/id.json:102` · `machines.h201` | Berjalan di setiap GB10 |
| `website/i18n/id.json:103` · `machines.p02` | Semuanya memakai chip yang sama, memori terpadu 128 GB, dan DGX OS 7, jadi satu penginstal mencakup semuanya. Ragon dikembangkan dan diuji setiap hari di ASUS Ascent GX10; yang lain dicakup oleh tes. |
| `website/i18n/id.json:105` · `faq.summary02` | Apakah saya butuh GB10? |
| `website/i18n/id.json:106` · `faq.p03` | Ya, untuk menjalankan modelnya. Komputer Anda yang lain memakainya sebagai klien: Linux (Arm atau x86) dan macOS dengan perintah instalasi yang sama, Windows (Arm atau x86, pratinjau) dengan baris PowerShell. |
| `website/i18n/id.json:109` · `faq.summary08` | Apa yang saya butuhkan selain mesinnya? |
| `website/i18n/id.json:110` · `faq.p09` | OS bawaannya (DGX OS 7, atau Ubuntu 24.04 jika vendor menawarkannya), Docker dengan NVIDIA Container Toolkit, Python 3, dan Git. Di Ubuntu biasa, ragon-admin host check memberi tahu apa yang kurang. |
| `website/i18n/id.json:114` · `faq.p13` | Qwen3.8-27B dalam format NVFP4 4-bit NVIDIA, dilayani oleh mesin kami ragon-serve dengan drafter DFlash2 (SGLang tetap menjadi cadangan sepanjang 0.9.x), dipilih dan disetel untuk GB10. Bobot sekitar 20 GB; sekitar 38 GB memori mesin tetap bebas selama melayani. |
| `website/i18n/id.json:116` · `cta.p02` | Jika Anda percaya kode seharusnya tetap berada di meja tempat ia ditulis, beri bintang pada repositori: begitulah pemilik GB10 lain menemukan Ragon. |
| `website/i18n/id.json:135` · `new.c2_p` | ragon-serve melayani Qwen3.8-27B di GB10 pada konteks 262K, setiap node mendapat Forgejo privat, dan Mini App Telegram bekerja langsung di repositori Anda. |
| `website/i18n/id.json:142` · `surfaces.r3_p` | Hubungkan JetBrains atau VS Code melalui stdio MCP (ragon-admin mcp), atau kirim pesan ke GB10 Anda dari Signal (Catatan untuk Diri Sendiri), Telegram (dengan meja kerja repositori Mini App), dan Matrix lewat Tailscale. Setiap jembatan ponsel tetap mati sampai Anda menyalakannya. |
| `website/i18n/ja.json:3` · `meta.description` | コーディングエージェント、チャットアシスタント、デスクトップアプリのすべてが、あなた自身の GB10 の上だけで動きます。クラウドなし。アカウントなし。API 料金なし。テレメトリなし。 |
| `website/i18n/ja.json:5` · `meta.og_description` | コーディングエージェント、チャットアシスタント、デスクトップアプリのすべてが、あなた自身の GB10 の上だけで動きます。クラウドなし。アカウントなし。API 料金なし。テレメトリなし。 |
| `website/i18n/ja.json:18` · `install.p02` | コーディングエージェント、チャットアシスタント、デスクトップアプリのすべてが、あなた自身の GB10 の上だけで動きます。クラウドなし。アカウントなし。API 料金なし。テレメトリなし。 |
| `website/i18n/ja.json:22` · `install.p06` | NVIDIA DGX Spark とすべての GB10 マシンで動作します。スクリプトは各ダウンロードをリリースのチェックサムで検証し、sudo コマンドは実行前に毎回表示します。気になる方は、先にスクリプトを読むこともできます。 |
| `website/i18n/ja.json:24` · `install.p08` | ほかのコンピュータは、ローカルネットワーク越しに GB10 のモデルを使います。Mac や別の Linux マシンでも、上と同じコマンドで ragon クライアントがインストールされ、GB10 は自動的に見つかります。 |
| `website/i18n/ja.json:27` · `install.p12` | PowerShell で実行します。管理者権限なしでインストールでき、そのあと Windows がエージェントのサンドボックスを設定するかどうか 1 度だけ確認します。まだ署名されていないため、スマート アプリ コントロール（Smart App Control）をオフにしておく必要があります。スクリプトを読む。 |
| `website/i18n/ja.json:31` · `new.p02` | Ragon のデスクトップアプリは、Ask と Work を 1 つのウィンドウにまとめました。Work はエージェントセッションのための本格的な作業台です。ファイル、スキル、コマンドを扱えるコンポーザー、ステージ・取り消し・コミットができるレビューペイン、ワークツリー、ターミナルタブ、スレッドの横にあるファイルツリーとファイルタブを備えています。ほかのコンピュータでは GB10 のクライアントとして動作し、GB10 はローカルネットワーク上で自動的に見つかります。 |
| `website/i18n/ja.json:35` · `new.p06` | GB10 では、ragon_&lt;version&gt;_arm64.deb がアプリ本体、ランチャーのエントリ、ragon-app コマンド、そして必要なサンドボックスのプロファイルをインストールします： |
| `website/i18n/ja.json:46` · `proof.p02` | クラウドのコーディングエージェントは、ソースコードを他人のサーバーに送ります。Ragon はどこにも送りません。モデルはあなたの GB10 で動き、Ragon の中に外へ通信するものは何もありません。利用状況の分析も、メトリクスも、サインインも、「匿名」のクラッシュレポートもありません。だから、アップロードが許されないコードにも使えます。顧客の案件、規制対象のデータ、未発表の製品などです。 |
| `website/i18n/ja.json:62` · `why.li16` | チューニング不要：モデル、コンテキスト、カーネル、投機的デコーディングは GB10 向けに選定済みです。 |
| `website/i18n/ja.json:80` · `features.p15` | Ask と Work が 1 つのウィンドウに。GB10、Mac、Linux、Windows で使えます。承認付きのエージェントセッション、レビューペイン、ワークツリー、元に戻す機能を備えています。 |
| `website/i18n/ja.json:102` · `machines.h201` | すべての GB10 で動作 |
| `website/i18n/ja.json:103` · `machines.p02` | どれも同じチップ、128 GB のユニファイドメモリ、DGX OS 7 を共有しているので、インストーラ 1 つですべてをカバーできます。Ragon は ASUS Ascent GX10 で毎日開発・テストしており、ほかの機種はテストでカバーしています。 |
| `website/i18n/ja.json:105` · `faq.summary02` | GB10 は必須ですか？ |
| `website/i18n/ja.json:106` · `faq.p03` | モデルを動かすには必要です。ほかのコンピュータはクライアントとしてそれを使います。Linux（Arm または x86）と macOS は同じインストールコマンドで、Windows（Arm または x86、プレビュー）はPowerShell の 1 行で使えます。 |
| `website/i18n/ja.json:109` · `faq.summary08` | マシン以外に必要なものは？ |
| `website/i18n/ja.json:110` · `faq.p09` | 付属の OS（DGX OS 7、ベンダーが提供している場合は Ubuntu 24.04）、NVIDIA Container Toolkit 入りの Docker、Python 3、Git です。素の Ubuntu では、ragon-admin host check が足りないものを教えてくれます。 |
| `website/i18n/ja.json:114` · `faq.p13` | NVIDIA の 4 ビット NVFP4 形式の Qwen3.8-27B を、DFlash2 ドラフターを組み合わせた自社エンジン ragon-serve で配信します（0.9.x の間は SGLang がフォールバックとして残ります）。GB10 向けに選定・チューニングしたものです。重みは約 20 GB で、配信中もマシンのメモリは約 38 GB 空いたままです。 |
| `website/i18n/ja.json:116` · `cta.p02` | コードは書かれた机の上にとどまるべきだと思うなら、リポジトリにスターをお願いします。ほかの GB10 オーナーが Ragon を見つける手がかりになります。 |
| `website/i18n/ja.json:135` · `new.c2_p` | ragon-serve が GB10 上で Qwen3.8-27B を 262K コンテキストで提供し、各ノードに非公開 Forgejo を構成、Telegram ミニアプリから直接リポジトリで作業できます。 |
| `website/i18n/ja.json:142` · `surfaces.r3_p` | stdio MCP（ragon-admin mcp）で JetBrains や VS Code を接続したり、Signal（自分へのメモ）、Telegram（ミニアプリのリポジトリ作業台付き）、Tailscale 経由の Matrix から GB10 にメッセージを送れます。各ブリッジは有効化するまでオフのままです。 |
| `website/i18n/mr.json:3` · `meta.description` | एक कोडिंग एजंट, एक चॅट असिस्टंट आणि एक डेस्कटॉप ॲप, सगळे पूर्णपणे तुमच्या स्वतःच्या GB10 वर चालतात. क्लाउड नाही. अकाउंट नाही. API बिल नाही. टेलिमेट्री नाही. |
| `website/i18n/mr.json:5` · `meta.og_description` | एक कोडिंग एजंट, एक चॅट असिस्टंट आणि एक डेस्कटॉप ॲप, सगळे पूर्णपणे तुमच्या स्वतःच्या GB10 वर चालतात. क्लाउड नाही. अकाउंट नाही. API बिल नाही. टेलिमेट्री नाही. |
| `website/i18n/mr.json:18` · `install.p02` | एक कोडिंग एजंट, एक चॅट असिस्टंट आणि एक डेस्कटॉप ॲप, सगळे पूर्णपणे तुमच्या स्वतःच्या GB10 वर चालतात. क्लाउड नाही. अकाउंट नाही. API बिल नाही. टेलिमेट्री नाही. |
| `website/i18n/mr.json:22` · `install.p06` | NVIDIA DGX Spark आणि प्रत्येक GB10 मशीनवर चालते. स्क्रिप्ट प्रत्येक डाउनलोड रिलीझच्या चेकसमशी पडताळते आणि प्रत्येक sudo कमांड चालवण्यापूर्वी ती दाखवते. हवे असल्यास आधी ती वाचा. |
| `website/i18n/mr.json:24` · `install.p08` | तुमचे इतर कॉम्प्युटर लोकल नेटवर्कवरून GB10 चे मॉडेल वापरतात. Mac किंवा दुसऱ्या Linux मशीनवर वरचीच कमांड ragon क्लायंट इन्स्टॉल करते; तो GB10 स्वतःहून शोधतो. |
| `website/i18n/mr.json:27` · `install.p12` | PowerShell मध्ये. प्रशासक अधिकारांशिवाय इन्स्टॉल होते, मग Windows एकदा एजंटचा सँडबॉक्स सेट करायला सांगते. अजून साइन केलेले नाही, म्हणून Smart App Control बंद असायला हवे. स्क्रिप्ट वाचा. |
| `website/i18n/mr.json:31` · `new.p02` | Ragon चे डेस्कटॉप ॲप Ask आणि Work एकाच विंडोत ठेवते. Work म्हणजे एजंट सेशनसाठी पूर्ण वर्कबेंच: फाइल, स्किल आणि कमांड असलेला कंपोझर, स्टेज, रिव्हर्ट आणि कमिट करण्यासाठी रिव्ह्यू पेन, वर्कट्री, टर्मिनल टॅब, आणि थ्रेडच्या शेजारी फाइल ट्री व फाइल टॅब. तुमच्या इतर कॉम्प्युटरवर ते तुमच्या GB10 चे क्लायंट म्हणून चालते आणि त्याला लोकल नेटवर्कवर शोधते. |
| `website/i18n/mr.json:35` · `new.p06` | GB10 वर ragon_&lt;version&gt;_arm64.deb ॲप, त्याची लाँचर एंट्री आणि ragon-app कमांड इन्स्टॉल करते, सोबत त्याला लागणारा सँडबॉक्स प्रोफाइल: |
| `website/i18n/mr.json:46` · `proof.p02` | क्लाउड कोडिंग एजंट तुमचा सोर्स कोड दुसऱ्याच्या सर्व्हरवर पाठवतात. Ragon तो कुठेही पाठवत नाही: मॉडेल तुमच्या GB10 वर चालते, आणि Ragon मधले काहीही बाहेर संपर्क साधत नाही. वापराचे विश्लेषण नाही, मेट्रिक्स नाहीत, साइन-इन नाही, "अनामिक" क्रॅश रिपोर्ट नाहीत. त्यामुळे अपलोड करण्याची परवानगी नसलेल्या कोडसाठी ते वापरता येते: क्लायंटचे काम, नियंत्रित डेटा, अप्रकाशित उत्पादने. |
| `website/i18n/mr.json:62` · `why.li16` | ट्यूनिंग नाही: मॉडेल, कॉन्टेक्स्ट, कर्नल आणि स्पेक्युलेटिव्ह डिकोडिंग GB10 साठी निवडले आहेत. |
| `website/i18n/mr.json:80` · `features.p15` | Ask आणि Work एका विंडोत, GB10, Mac, Linux किंवा Windows वर: मंजुरीसह एजंट सेशन, रिव्ह्यू पेन, वर्कट्री आणि अनडू. |
| `website/i18n/mr.json:102` · `machines.h201` | प्रत्येक GB10 वर चालते |
| `website/i18n/mr.json:103` · `machines.p02` | त्यांच्यात तीच चिप, 128 GB युनिफाइड मेमरी आणि DGX OS 7 आहे, म्हणून एकच इन्स्टॉलर सर्वांसाठी पुरेसा आहे. Ragon चा विकास आणि चाचणी रोज ASUS Ascent GX10 वर होते; इतरांसाठी टेस्टने खात्री केली जाते. |
| `website/i18n/mr.json:105` · `faq.summary02` | मला GB10 लागेल का? |
| `website/i18n/mr.json:106` · `faq.p03` | हो, मॉडेल चालवण्यासाठी. तुमचे इतर कॉम्प्युटर त्याचे क्लायंट म्हणून चालतात: Linux (Arm किंवा x86) आणि macOS त्याच इन्स्टॉल कमांडने, Windows (Arm किंवा x86, प्रिव्ह्यू) PowerShell च्या ओळीने. |
| `website/i18n/mr.json:109` · `faq.summary08` | मशीनशिवाय आणखी काय लागते? |
| `website/i18n/mr.json:110` · `faq.p09` | त्यासोबत येणारी OS (DGX OS 7, किंवा जिथे विक्रेता देतो तिथे Ubuntu 24.04), NVIDIA Container Toolkit सह Docker, Python 3 आणि Git. साध्या Ubuntu वर ragon-admin host check काय कमी आहे ते सांगते. |
| `website/i18n/mr.json:114` · `faq.p13` | NVIDIA च्या 4-बिट NVFP4 फॉरमॅटमधील Qwen3.8-27B, आमच्या इंजिन ragon-serve वर DFlash2 ड्राफ्टरसह (संपूर्ण 0.9.x मध्ये SGLang फॉलबॅक म्हणून राहते), GB10 साठी निवडलेले आणि ट्यून केलेले. सुमारे 20 GB चे वेट्स; सर्व्ह करताना मशीनची सुमारे 38 GB मेमरी मोकळी राहते. |
| `website/i18n/mr.json:116` · `cta.p02` | कोड ज्या डेस्कवर लिहिला गेला तिथेच राहिला पाहिजे असे तुम्हाला वाटत असेल, तर रिपॉझिटरीला स्टार द्या: अशा प्रकारे इतर GB10 मालकांना Ragon सापडते. |
| `website/i18n/mr.json:135` · `new.c2_p` | ragon-serve GB10 वर 262K संदर्भासह Qwen3.8-27B चालवते, प्रत्येक नोडला खाजगी Forgejo मिळते आणि Telegram Mini App थेट तुमच्या रिपॉझिटरीवर काम करते. |
| `website/i18n/mr.json:142` · `surfaces.r3_p` | stdio MCP (ragon-admin mcp) द्वारे JetBrains किंवा VS Code जोडा, किंवा Signal (Note to Self), Telegram (Mini App रिपॉझिटरी वर्कबेंचसह) आणि Tailscale वरील Matrix वरून तुमच्या GB10 ला संदेश पाठवा. तुम्ही चालू करेपर्यंत प्रत्येक फोन ब्रिज बंद राहतो. |
| `website/i18n/pcm.json:3` · `meta.description` | Coding agent, chat assistant and desktop app, all dey run fully for your own GB10. No cloud. No account. No API bill. No telemetry. |
| `website/i18n/pcm.json:5` · `meta.og_description` | Coding agent, chat assistant and desktop app, all dey run fully for your own GB10. No cloud. No account. No API bill. No telemetry. |
| `website/i18n/pcm.json:18` · `install.p02` | Coding agent, chat assistant and desktop app, all dey run fully for your own GB10. No cloud. No account. No API bill. No telemetry. |
| `website/i18n/pcm.json:22` · `install.p06` | E dey work for NVIDIA DGX Spark and every GB10 machine. Di script dey check every download against di release checksums and e dey show every sudo command before e run am. Read am first if you want. |
| `website/i18n/pcm.json:24` · `install.p08` | Your oda computers dey use di GB10 model through di local network. For Mac or any oda Linux machine, di same command wey dey up go install di ragon client; e go find di GB10 by itself. |
| `website/i18n/pcm.json:27` · `install.p12` | For PowerShell. E no need administrator rights to install, then Windows go ask once to set up di agent sandbox. Dem never sign am yet, so Smart App Control must dey off. Read di script. |
| `website/i18n/pcm.json:31` · `new.p02` | Ragon desktop app put Ask and Work for one window. Work na full workbench for agent sessions: composer wey get files, skills and commands, review pane to stage, revert and commit, worktrees, terminal tabs, and file tree and file tabs beside di thread. For your oda computers, e be client of your GB10, wey e dey find for di local network. |
| `website/i18n/pcm.json:35` · `new.p06` | For di GB10, ragon_&lt;version&gt;_arm64.deb dey install di app, im launcher entry and di ragon-app command, with di sandbox profile wey e need: |
| `website/i18n/pcm.json:46` · `proof.p02` | Cloud coding agents dey send your source code go anoda person servers. Ragon no dey send am anywhere: di model dey run for your GB10, and nothing inside Ragon dey phone home. No usage analytics, no metrics, no sign-in, no "anonymous" crash reports. Dat one make e fit work for code wey dem no allow you upload: client work, regulated data, unreleased products. |
| `website/i18n/pcm.json:62` · `why.li16` | No tuning: model, context, kernels and speculative decoding dem don choose am for di GB10. |
| `website/i18n/pcm.json:80` · `features.p15` | Ask and Work for one window, for GB10, Mac, Linux or Windows: agent sessions with approvals, review pane, worktrees and undo. |
| `website/i18n/pcm.json:102` · `machines.h201` | E dey run for every GB10 |
| `website/i18n/pcm.json:103` · `machines.p02` | Dem share di chip, di 128 GB unified memory and DGX OS 7, so one installer cover all of dem. Dem dey develop and test Ragon every day for di ASUS Ascent GX10; tests cover di oda ones. |
| `website/i18n/pcm.json:105` · `faq.summary02` | I need GB10? |
| `website/i18n/pcm.json:106` · `faq.p03` | Yes, to run di model. Your oda computers dey use am as clients: Linux (Arm or x86) and macOS with di same install command, Windows (Arm or x86, preview) with di PowerShell line. |
| `website/i18n/pcm.json:109` · `faq.summary08` | Wetin I need apart from di machine? |
| `website/i18n/pcm.json:110` · `faq.p09` | Di OS wey e come with (DGX OS 7, or Ubuntu 24.04 where di vendor offer am), Docker with di NVIDIA Container Toolkit, Python 3 and Git. For plain Ubuntu, ragon-admin host check go tell you wetin dey miss. |
| `website/i18n/pcm.json:114` · `faq.p13` | Qwen3.8-27B for NVIDIA 4-bit NVFP4 format, wey our own engine ragon-serve dey serve with DFlash2 drafter (SGLang remain as fallback for all of 0.9.x), dem choose and tune am for di GB10. About 20 GB of weights; roughly 38 GB of di machine memory go remain free while e dey serve. |
| `website/i18n/pcm.json:116` · `cta.p02` | If you believe say code suppose stay for di table wey dem write am, star di repository: na so oda GB10 owners dey find Ragon. |
| `website/i18n/pcm.json:135` · `new.c2_p` | ragon-serve dey run Qwen3.8-27B for GB10 with 262K context, every node get im own private Forgejo, and Telegram Mini App dey work straight on top your repo dem. |
| `website/i18n/pcm.json:142` · `surfaces.r3_p` | Join JetBrains or VS Code with stdio MCP (ragon-admin mcp), or message your GB10 from Signal (Note to Self), Telegram (with Mini App repo workbench) and Matrix on top Tailscale. Every phone bridge dey off until you turn am on. |
| `website/i18n/pt.json:3` · `meta.description` | Um agente de programação, um assistente de chat e um app de desktop, tudo rodando no seu próprio GB10. Sem nuvem. Sem conta. Sem fatura de API. Sem telemetria. |
| `website/i18n/pt.json:5` · `meta.og_description` | Um agente de programação, um assistente de chat e um app de desktop, tudo rodando no seu próprio GB10. Sem nuvem. Sem conta. Sem fatura de API. Sem telemetria. |
| `website/i18n/pt.json:18` · `install.p02` | Um agente de programação, um assistente de chat e um app de desktop, tudo rodando no seu próprio GB10. Sem nuvem. Sem conta. Sem fatura de API. Sem telemetria. |
| `website/i18n/pt.json:22` · `install.p06` | Funciona no NVIDIA DGX Spark e em toda máquina GB10. O script confere cada download com os checksums da versão e mostra cada comando sudo antes de executá-lo. Leia-o antes, se quiser. |
| `website/i18n/pt.json:24` · `install.p08` | Seus outros computadores usam o modelo do GB10 pela rede local. Em um Mac ou em outra máquina Linux, o mesmo comando acima instala o cliente ragon, que encontra o GB10 sozinho. |
| `website/i18n/pt.json:27` · `install.p12` | No PowerShell. Instala sem direitos de administrador e depois o Windows pede uma vez para configurar o sandbox do agente. Ainda sem assinatura, então o Smart App Control precisa estar desativado. Leia o script. |
| `website/i18n/pt.json:31` · `new.p02` | O app de desktop do Ragon reúne Ask e Work em uma só janela. Work é uma bancada completa para sessões de agente: um compositor com arquivos, skills e comandos, um painel de revisão para preparar, reverter e fazer commit, worktrees, abas de terminal, e uma árvore de arquivos com abas de arquivo ao lado da conversa. Nos seus outros computadores ele é um cliente do seu GB10, que encontra na rede local. |
| `website/i18n/pt.json:35` · `new.p06` | No GB10, ragon_&lt;version&gt;_arm64.deb instala o app, sua entrada no menu e o comando ragon-app, com o perfil de sandbox de que ele precisa: |
| `website/i18n/pt.json:46` · `proof.p02` | Agentes de programação na nuvem enviam seu código-fonte para os servidores de outra empresa. O Ragon não o envia para lugar nenhum: o modelo roda no seu GB10 e nada no Ragon liga para casa. Sem análise de uso, sem métricas, sem login, sem relatórios de falha “anônimos”. Isso o torna utilizável com código que você não pode enviar: trabalho de clientes, dados regulados, produtos não lançados. |
| `website/i18n/pt.json:62` · `why.li16` | Sem ajustes: modelo, contexto, kernels e decodificação especulativa são escolhidos para o GB10. |
| `website/i18n/pt.json:80` · `features.p15` | Ask e Work em uma só janela, no GB10, em um Mac, Linux ou Windows: sessões de agente com aprovações, painel de revisão, worktrees e desfazer. |
| `website/i18n/pt.json:102` · `machines.h201` | Roda em todo GB10 |
| `website/i18n/pt.json:103` · `machines.p02` | Eles compartilham o chip, os 128 GB de memória unificada e o DGX OS 7, então um instalador cobre todos. O Ragon é desenvolvido e testado diariamente no ASUS Ascent GX10; os demais são cobertos por testes. |
| `website/i18n/pt.json:105` · `faq.summary02` | Preciso de um GB10? |
| `website/i18n/pt.json:106` · `faq.p03` | Sim, para rodar o modelo. Seus outros computadores o usam como clientes: Linux (Arm ou x86) e macOS com o mesmo comando de instalação, Windows (Arm ou x86, preview) com a linha do PowerShell. |
| `website/i18n/pt.json:109` · `faq.summary08` | O que preciso além da máquina? |
| `website/i18n/pt.json:110` · `faq.p09` | O sistema operacional que ela traz (DGX OS 7, ou Ubuntu 24.04 onde o fabricante o oferece), Docker com o NVIDIA Container Toolkit, Python 3 e Git. Em um Ubuntu comum, ragon-admin host check diz o que está faltando. |
| `website/i18n/pt.json:114` · `faq.p13` | Qwen3.8-27B no formato NVFP4 de 4 bits da NVIDIA, servido pelo nosso motor ragon-serve com um drafter DFlash2 (o SGLang continua como alternativa em toda a 0.9.x), escolhido e ajustado para o GB10. Cerca de 20 GB de pesos; aproximadamente 38 GB da memória da máquina continuam livres enquanto ele serve. |
| `website/i18n/pt.json:116` · `cta.p02` | Se você acredita que o código deve ficar na mesa em que foi escrito, dê uma estrela no repositório: é assim que outros donos de GB10 encontram o Ragon. |
| `website/i18n/pt.json:135` · `new.c2_p` | O ragon-serve serve o Qwen3.8-27B no GB10 com contexto de 262K, cada nó ganha um Forgejo privado e o Mini App do Telegram funciona direto nos seus repositórios. |
| `website/i18n/pt.json:142` · `surfaces.r3_p` | Conecte o JetBrains ou VS Code via stdio MCP (ragon-admin mcp), ou envie mensagens ao seu GB10 pelo Signal (Recado para mim), Telegram (com a bancada de repositórios no Mini App) e Matrix via Tailscale. Cada ponte de celular fica desligada até você ativá-la. |
| `website/i18n/ru.json:3` · `meta.description` | Кодинг-агент, чат-ассистент и десктопное приложение, которые целиком работают на вашем собственном GB10. Без облака. Без аккаунта. Без счетов за API. Без телеметрии. |
| `website/i18n/ru.json:5` · `meta.og_description` | Кодинг-агент, чат-ассистент и десктопное приложение, которые целиком работают на вашем собственном GB10. Без облака. Без аккаунта. Без счетов за API. Без телеметрии. |
| `website/i18n/ru.json:18` · `install.p02` | Кодинг-агент, чат-ассистент и десктопное приложение, которые целиком работают на вашем собственном GB10. Без облака. Без аккаунта. Без счетов за API. Без телеметрии. |
| `website/i18n/ru.json:22` · `install.p06` | Работает на NVIDIA DGX Spark и на любой машине с GB10. Скрипт проверяет каждую загрузку по контрольным суммам релиза и показывает каждую команду sudo перед запуском. Сначала прочитайте его, если хотите. |
| `website/i18n/ru.json:24` · `install.p08` | Ваши остальные компьютеры используют модель GB10 по локальной сети. На Mac или другой Linux-машине та же команда выше ставит клиент ragon; он сам находит GB10. |
| `website/i18n/ru.json:27` · `install.p12` | В PowerShell. Установка идёт без прав администратора, после чего Windows один раз спросит о настройке песочницы агента. Пока без подписи, поэтому Smart App Control должен быть выключен. Прочитать скрипт. |
| `website/i18n/ru.json:31` · `new.p02` | Десктопное приложение Ragon объединяет Ask и Work в одном окне. Work — полноценный верстак для агентских сессий: поле ввода с файлами, навыками и командами, панель ревью, где можно добавлять в индекс, откатывать и коммитить, worktree, вкладки терминала, а также дерево файлов и вкладки файлов рядом с потоком. На ваших остальных компьютерах оно служит клиентом вашего GB10, который находит в локальной сети. |
| `website/i18n/ru.json:35` · `new.p06` | На GB10 пакет ragon_&lt;version&gt;_arm64.deb ставит приложение, его запись в меню и команду ragon-app вместе с нужным профилем песочницы: |
| `website/i18n/ru.json:46` · `proof.p02` | Облачные кодинг-агенты отправляют ваш исходный код на чужие серверы. Ragon не отправляет его никуда: модель работает на вашем GB10, и ничто в Ragon не отправляет данные «домой». Ни аналитики использования, ни метрик, ни входа в аккаунт, ни «анонимных» отчётов о сбоях. Поэтому его можно использовать для кода, который нельзя выгружать: клиентских проектов, регулируемых данных, неизданных продуктов. |
| `website/i18n/ru.json:62` · `why.li16` | Без тюнинга: модель, контекст, ядра и спекулятивное декодирование подобраны под GB10. |
| `website/i18n/ru.json:80` · `features.p15` | Ask и Work в одном окне: на GB10, Mac, Linux или Windows. Агентские сессии с подтверждениями, панель ревью, worktree и отмена. |
| `website/i18n/ru.json:102` · `machines.h201` | Работает на любом GB10 |
| `website/i18n/ru.json:103` · `machines.p02` | У них общий чип, 128 ГБ унифицированной памяти и DGX OS 7, поэтому один установщик подходит для всех. Ragon ежедневно разрабатывается и тестируется на ASUS Ascent GX10; остальные покрыты тестами. |
| `website/i18n/ru.json:105` · `faq.summary02` | Нужен ли мне GB10? |
| `website/i18n/ru.json:106` · `faq.p03` | Да, чтобы запускать модель. Остальные ваши компьютеры используют его как клиенты: Linux (Arm или x86) и macOS с той же командой установки, Windows (Arm или x86, превью) со строкой PowerShell. |
| `website/i18n/ru.json:109` · `faq.summary08` | Что нужно, кроме самой машины? |
| `website/i18n/ru.json:110` · `faq.p09` | Поставляемая с ней ОС (DGX OS 7 или Ubuntu 24.04, где её предлагает вендор), Docker с NVIDIA Container Toolkit, Python 3 и Git. На обычной Ubuntu ragon-admin host check подскажет, чего не хватает. |
| `website/i18n/ru.json:114` · `faq.p13` | Qwen3.8-27B в 4-битном формате NVIDIA NVFP4, обслуживается нашим движком ragon-serve с драфтером DFlash2 (SGLang остаётся запасным вариантом на протяжении всей 0.9.x), выбрана и настроена под GB10. Около 20 ГБ весов; пока она работает, около 38 ГБ памяти машины остаются свободными. |
| `website/i18n/ru.json:116` · `cta.p02` | Если вы считаете, что код должен оставаться на столе, за которым его написали, поставьте репозиторию звезду: так другие владельцы GB10 находят Ragon. |
| `website/i18n/ru.json:135` · `new.c2_p` | ragon-serve обслуживает Qwen3.8-27B на GB10 с контекстом 262K, каждый узел получает приватный Forgejo, а мини-приложение Telegram работает прямо с вашими репозиториями. |
| `website/i18n/ru.json:142` · `surfaces.r3_p` | Подключите JetBrains или VS Code по stdio MCP (ragon-admin mcp) или пишите своему GB10 из Signal (Заметки для себя), Telegram (с рабочей средой репозиториев в Mini App) и Matrix через Tailscale. Каждый телефонный мост выключен, пока вы сами его не включите. |
| `website/i18n/sw.json:3` · `meta.description` | Wakala wa uandishi wa msimbo, msaidizi wa mazungumzo na programu ya desktop, vyote vikifanya kazi kikamilifu kwenye GB10 yako mwenyewe. Bila cloud. Bila akaunti. Bila bili ya API. Bila telemetry. |
| `website/i18n/sw.json:5` · `meta.og_description` | Wakala wa uandishi wa msimbo, msaidizi wa mazungumzo na programu ya desktop, vyote vikifanya kazi kikamilifu kwenye GB10 yako mwenyewe. Bila cloud. Bila akaunti. Bila bili ya API. Bila telemetry. |
| `website/i18n/sw.json:18` · `install.p02` | Wakala wa uandishi wa msimbo, msaidizi wa mazungumzo na programu ya desktop, vyote vikifanya kazi kikamilifu kwenye GB10 yako mwenyewe. Bila cloud. Bila akaunti. Bila bili ya API. Bila telemetry. |
| `website/i18n/sw.json:22` · `install.p06` | Inafanya kazi kwenye NVIDIA DGX Spark na kila mashine ya GB10. Hati hii inakagua kila upakuaji kwa checksum za toleo na inaonyesha kila amri ya sudo kabla ya kuiendesha. Isome kwanza ukipenda. |
| `website/i18n/sw.json:24` · `install.p08` | Kompyuta zako nyingine zinatumia modeli ya GB10 kupitia mtandao wa ndani. Kwenye Mac au mashine nyingine ya Linux, amri ile ile hapo juu inasakinisha client ya ragon; inaipata GB10 yenyewe. |
| `website/i18n/sw.json:27` · `install.p12` | Kwenye PowerShell. Inasakinisha bila haki za msimamizi, kisha Windows inauliza mara moja kuandaa sandbox ya wakala. Bado haijatiwa saini, kwa hivyo Smart App Control lazima izimwe. Soma hati. |
| `website/i18n/sw.json:31` · `new.p02` | Programu ya desktop ya Ragon inaweka Ask na Work katika dirisha moja. Work ni meza kamili ya kazi kwa vikao vya wakala: composer yenye faili, skill na amri, kidirisha cha review cha kuweka stage, kurudisha nyuma na kufanya commit, worktree, tabo za terminal, na mti wa faili na tabo za faili kando ya thread. Kwenye kompyuta zako nyingine ni client ya GB10 yako, ambayo inaipata kwenye mtandao wa ndani. |
| `website/i18n/sw.json:35` · `new.p06` | Kwenye GB10, ragon_&lt;version&gt;_arm64.deb inasakinisha programu, kiingilio chake cha kuzindua na amri ya ragon-app, pamoja na wasifu wa sandbox unaohitajika: |
| `website/i18n/sw.json:46` · `proof.p02` | Mawakala wa uandishi wa msimbo wa cloud hutuma msimbo wako wa chanzo kwenye seva za mtu mwingine. Ragon haupeleki popote: modeli inaendeshwa kwenye GB10 yako, na hakuna kitu ndani ya Ragon kinachowasiliana na seva za nje. Hakuna uchanganuzi wa matumizi, hakuna metriki, hakuna kuingia, hakuna ripoti za hitilafu za "bila jina". Hivyo inaweza kutumika kwa msimbo usioruhusiwa kuupakia: kazi za wateja, data iliyodhibitiwa, bidhaa ambazo hazijatolewa. |
| `website/i18n/sw.json:62` · `why.li16` | Bila tuning: modeli, muktadha, kernel na speculative decoding vimechaguliwa kwa ajili ya GB10. |
| `website/i18n/sw.json:80` · `features.p15` | Ask na Work katika dirisha moja, kwenye GB10, Mac, Linux au Windows: vikao vya wakala vyenye idhini, kidirisha cha review, worktree na kutendua. |
| `website/i18n/sw.json:102` · `machines.h201` | Inafanya kazi kwenye kila GB10 |
| `website/i18n/sw.json:103` · `machines.p02` | Zinashiriki chipu, kumbukumbu iliyounganishwa ya 128 GB na DGX OS 7, kwa hivyo kisakinishi kimoja kinazihudumia zote. Ragon inatengenezwa na kujaribiwa kila siku kwenye ASUS Ascent GX10; zilizobaki zinashughulikiwa na majaribio. |
| `website/i18n/sw.json:105` · `faq.summary02` | Je, ninahitaji GB10? |
| `website/i18n/sw.json:106` · `faq.p03` | Ndiyo, ili kuendesha modeli. Kompyuta zako nyingine zinaitumia kama clients: Linux (Arm au x86) na macOS kwa amri ileile ya usakinishaji, Windows (Arm au x86, onyesho) kwa mstari wa PowerShell. |
| `website/i18n/sw.json:109` · `faq.summary08` | Ninahitaji nini mbali na mashine? |
| `website/i18n/sw.json:110` · `faq.p09` | Mfumo wa uendeshaji unaokuja nao (DGX OS 7, au Ubuntu 24.04 pale muuzaji anapoutoa), Docker na NVIDIA Container Toolkit, Python 3 na Git. Kwenye Ubuntu ya kawaida, ragon-admin host check inakuambia kinachokosekana. |
| `website/i18n/sw.json:114` · `faq.p13` | Qwen3.8-27B katika umbizo la NVFP4 la biti 4 la NVIDIA, inayohudumiwa na injini yetu ragon-serve pamoja na drafter ya DFlash2 (SGLang inabaki kuwa njia mbadala katika 0.9.x yote), iliyochaguliwa na kuboreshwa kwa GB10. Weights za takriban 20 GB; karibu 38 GB za kumbukumbu ya mashine zinabaki huru inapohudumia. |
| `website/i18n/sw.json:116` · `cta.p02` | Ukiamini msimbo unapaswa kubaki kwenye meza ulikoandikwa, weka nyota kwenye repositori: ndivyo wamiliki wengine wa GB10 wanavyoigundua Ragon. |
| `website/i18n/sw.json:135` · `new.c2_p` | ragon-serve inaendesha Qwen3.8-27B kwenye GB10 kwa muktadha wa 262K, kila nodi inapata Forgejo ya faragha, na Telegram Mini App inafanya kazi moja kwa moja kwenye hazina zako. |
| `website/i18n/sw.json:142` · `surfaces.r3_p` | Unganisha JetBrains au VS Code kupitia stdio MCP (ragon-admin mcp), au tuma ujumbe kwa GB10 yako kutoka Signal (Ujumbe Kwangu), Telegram (pamoja na Mini App) na Matrix kupitia Tailscale. Kila daraja la simu hubaki limezimwa hadi ulianzishe. |
| `website/i18n/te.json:3` · `meta.description` | కోడింగ్ ఏజెంట్, చాట్ అసిస్టెంట్, డెస్క్‌టాప్ యాప్, అన్నీ పూర్తిగా మీ సొంత GB10 మీదే నడుస్తాయి. క్లౌడ్ లేదు. ఖాతా లేదు. API బిల్లు లేదు. టెలిమెట్రీ లేదు. |
| `website/i18n/te.json:5` · `meta.og_description` | కోడింగ్ ఏజెంట్, చాట్ అసిస్టెంట్, డెస్క్‌టాప్ యాప్, అన్నీ పూర్తిగా మీ సొంత GB10 మీదే నడుస్తాయి. క్లౌడ్ లేదు. ఖాతా లేదు. API బిల్లు లేదు. టెలిమెట్రీ లేదు. |
| `website/i18n/te.json:18` · `install.p02` | కోడింగ్ ఏజెంట్, చాట్ అసిస్టెంట్, డెస్క్‌టాప్ యాప్, అన్నీ పూర్తిగా మీ సొంత GB10 మీదే నడుస్తాయి. క్లౌడ్ లేదు. ఖాతా లేదు. API బిల్లు లేదు. టెలిమెట్రీ లేదు. |
| `website/i18n/te.json:22` · `install.p06` | NVIDIA DGX Spark మీద, అన్ని GB10 మెషీన్ల మీద పనిచేస్తుంది. స్క్రిప్ట్ ప్రతి డౌన్‌లోడ్‌ను రిలీజ్ చెక్‌సమ్‌లతో సరిచూస్తుంది, ప్రతి sudo కమాండ్‌ను నడిపే ముందు చూపిస్తుంది. కావాలంటే ముందు దాన్ని చదవండి. |
| `website/i18n/te.json:24` · `install.p08` | మీ ఇతర కంప్యూటర్లు లోకల్ నెట్‌వర్క్ ద్వారా GB10 మోడల్‌ను వాడుకుంటాయి. Mac లేదా మరో Linux మెషీన్‌లో పైన ఉన్న అదే కమాండ్ ragon క్లయింట్‌ను ఇన్‌స్టాల్ చేస్తుంది; అది GB10 ను తనంతట తానే కనుగొంటుంది. |
| `website/i18n/te.json:27` · `install.p12` | PowerShell లో. అడ్మినిస్ట్రేటర్ హక్కులు లేకుండా ఇన్‌స్టాల్ అవుతుంది, తర్వాత ఏజెంట్ శాండ్‌బాక్స్ సెటప్ కోసం Windows ఒక్కసారి అడుగుతుంది. ఇంకా సైన్ చేయలేదు, కాబట్టి Smart App Control ఆఫ్‌లో ఉండాలి. స్క్రిప్ట్ చదవండి. |
| `website/i18n/te.json:31` · `new.p02` | Ragon డెస్క్‌టాప్ యాప్ Ask, Work లను ఒకే విండోలో ఉంచుతుంది. Work అనేది ఏజెంట్ సెషన్ల కోసం పూర్తి వర్క్‌బెంచ్: ఫైళ్లు, స్కిల్స్, కమాండ్లతో కంపోజర్, స్టేజ్ చేయడానికి, వెనక్కి తీసుకోవడానికి, కమిట్ చేయడానికి రివ్యూ పేన్, వర్క్‌ట్రీలు, టెర్మినల్ ట్యాబ్‌లు, థ్రెడ్ పక్కనే ఫైల్ ట్రీ, ఫైల్ ట్యాబ్‌లు. మీ ఇతర కంప్యూటర్లలో ఇది మీ GB10 కు క్లయింట్; లోకల్ నెట్‌వర్క్‌లో దాన్ని కనుగొంటుంది. |
| `website/i18n/te.json:35` · `new.p06` | GB10 మీద ragon_&lt;version&gt;_arm64.deb యాప్‌ను, దాని లాంచర్ ఎంట్రీని, ragon-app కమాండ్‌ను, అవసరమైన శాండ్‌బాక్స్ ప్రొఫైల్‌తో సహా ఇన్‌స్టాల్ చేస్తుంది: |
| `website/i18n/te.json:46` · `proof.p02` | క్లౌడ్ కోడింగ్ ఏజెంట్లు మీ సోర్స్ కోడ్‌ను ఇతరుల సర్వర్లకు పంపుతాయి. Ragon దాన్ని ఎక్కడికీ పంపదు: మోడల్ మీ GB10 మీదే నడుస్తుంది, Ragon లో ఏదీ బయటికి సంప్రదించదు. వినియోగ విశ్లేషణలు, మెట్రిక్స్, సైన్-ఇన్, “అనామక” క్రాష్ రిపోర్టులు ఏవీ లేవు. అందువల్ల అప్‌లోడ్ చేయడానికి అనుమతి లేని కోడ్‌కు ఇది వాడదగినది: క్లయింట్ పని, నియంత్రిత డేటా, విడుదల కాని ఉత్పత్తులు. |
| `website/i18n/te.json:62` · `why.li16` | ట్యూనింగ్ లేదు: మోడల్, కాంటెక్స్ట్, కెర్నెల్స్, స్పెక్యులేటివ్ డీకోడింగ్ GB10 కోసం ఎంచుకున్నవి. |
| `website/i18n/te.json:80` · `features.p15` | Ask, Work ఒకే విండోలో, GB10, Mac, Linux లేదా Windows లో: ఆమోదాలు, రివ్యూ పేన్, వర్క్‌ట్రీలు, అన్‌డూతో ఏజెంట్ సెషన్లు. |
| `website/i18n/te.json:102` · `machines.h201` | ప్రతి GB10 మీద నడుస్తుంది |
| `website/i18n/te.json:103` · `machines.p02` | అవన్నీ ఒకే చిప్, 128 GB యూనిఫైడ్ మెమరీ, DGX OS 7 పంచుకుంటాయి, కాబట్టి ఒక ఇన్‌స్టాలర్ అన్నిటినీ కవర్ చేస్తుంది. Ragon ను ASUS Ascent GX10 మీద రోజూ అభివృద్ధి చేసి పరీక్షిస్తారు; మిగిలినవి టెస్టులతో కవర్ అవుతాయి. |
| `website/i18n/te.json:105` · `faq.summary02` | నాకు GB10 కావాలా? |
| `website/i18n/te.json:106` · `faq.p03` | అవును, మోడల్ నడపడానికి. మీ ఇతర కంప్యూటర్లు దాన్ని క్లయింట్లుగా వాడుతాయి: Linux (Arm లేదా x86), macOS అదే ఇన్‌స్టాల్ కమాండ్‌తో, Windows (Arm లేదా x86, ప్రివ్యూ) PowerShell లైన్ తో. |
| `website/i18n/te.json:109` · `faq.summary08` | మెషీన్ కాకుండా నాకు ఇంకా ఏమి కావాలి? |
| `website/i18n/te.json:110` · `faq.p09` | దానితో వచ్చే OS (DGX OS 7, లేదా విక్రేత ఇచ్చే చోట Ubuntu 24.04), NVIDIA Container Toolkit తో Docker, Python 3, Git. సాధారణ Ubuntu లో ragon-admin host check ఏమి లేదో చెబుతుంది. |
| `website/i18n/te.json:114` · `faq.p13` | NVIDIA 4-బిట్ NVFP4 ఫార్మాట్‌లో Qwen3.8-27B, DFlash2 డ్రాఫ్టర్‌తో మా ఇంజిన్ ragon-serve ద్వారా సర్వ్ అవుతుంది (0.9.x అంతటా SGLang ఫాల్‌బ్యాక్‌గా ఉంటుంది), GB10 కోసం ఎంచుకుని ట్యూన్ చేసినది. వెయిట్‌లు సుమారు 20 GB; సర్వ్ చేస్తున్నప్పుడు మెషీన్ మెమరీలో సుమారు 38 GB ఖాళీగా ఉంటుంది. |
| `website/i18n/te.json:116` · `cta.p02` | కోడ్ రాసిన డెస్క్ మీదే ఉండాలని మీరు నమ్మితే, రిపాజిటరీకి స్టార్ ఇవ్వండి: అలా ఇతర GB10 యజమానులు Ragon ను కనుగొంటారు. |
| `website/i18n/te.json:135` · `new.c2_p` | ragon-serve GB10 పై 262K కాంటెక్స్ట్‌తో Qwen3.8-27B ని అందిస్తుంది, ప్రతి నోడ్‌కు ప్రైవేట్ Forgejo లభిస్తుంది మరియు Telegram Mini App నేరుగా మీ రిపోజిటరీలపై పనిచేస్తుంది. |
| `website/i18n/te.json:142` · `surfaces.r3_p` | stdio MCP (ragon-admin mcp) ద్వారా JetBrains లేదా VS Code ని కనెక్ట్ చేయండి, లేదా Signal (Note to Self), Telegram (Mini App రిపోజిటరీ వర్క్‌బెంచ్‌తో) మరియు Tailscale పై Matrix నుండి మీ GB10 కి సందేశం పంపండి. మీరు ఆన్ చేసే వరకు ప్రతి ఫోన్ బ్రిడ్జ్ ఆఫ్‌లోనే ఉంటుంది. |
| `website/i18n/tr.json:3` · `meta.description` | Bir kodlama ajanı, bir sohbet asistanı ve bir masaüstü uygulaması; hepsi tamamen kendi GB10'unda çalışır. Bulut yok. Hesap yok. API faturası yok. Telemetri yok. |
| `website/i18n/tr.json:5` · `meta.og_description` | Bir kodlama ajanı, bir sohbet asistanı ve bir masaüstü uygulaması; hepsi tamamen kendi GB10'unda çalışır. Bulut yok. Hesap yok. API faturası yok. Telemetri yok. |
| `website/i18n/tr.json:18` · `install.p02` | Bir kodlama ajanı, bir sohbet asistanı ve bir masaüstü uygulaması; hepsi tamamen kendi GB10'unda çalışır. Bulut yok. Hesap yok. API faturası yok. Telemetri yok. |
| `website/i18n/tr.json:22` · `install.p06` | NVIDIA DGX Spark'ta ve her GB10 makinesinde çalışır. Betik, her indirmeyi sürümün sağlama toplamlarıyla doğrular ve her sudo komutunu çalıştırmadan önce ekrana yazar. İstersen önce oku. |
| `website/i18n/tr.json:24` · `install.p08` | Diğer bilgisayarların GB10'un modelini yerel ağ üzerinden kullanır. Bir Mac'te ya da başka bir Linux makinesinde yukarıdaki aynı komut ragon istemcisini kurar; GB10'u kendisi bulur. |
| `website/i18n/tr.json:27` · `install.p12` | PowerShell'de. Yönetici hakları olmadan kurulur, ardından Windows ajanın korumalı alanını kurmak için bir kez sorar. Henüz imzalı değil, bu yüzden Smart App Control kapalı olmalı. Betiği oku. |
| `website/i18n/tr.json:31` · `new.p02` | Ragon'un masaüstü uygulaması Ask ve Work'ü tek pencerede toplar. Work, ajan oturumları için eksiksiz bir tezgâhtır: dosyalı, beceri ve komutlu bir giriş alanı, hazırlamak, geri almak ve commit etmek için bir inceleme bölmesi, worktree'ler, terminal sekmeleri ve konuşmanın yanında bir dosya ağacı ile dosya sekmeleri. Diğer bilgisayarlarında, yerel ağda bulduğu GB10'unun istemcisi olarak çalışır. |
| `website/i18n/tr.json:35` · `new.p06` | GB10'da ragon_&lt;version&gt;_arm64.deb uygulamayı, başlatıcı girdisini ve ragon-app komutunu, ihtiyaç duyduğu korumalı alan profiliyle birlikte kurar: |
| `website/i18n/tr.json:46` · `proof.p02` | Bulut kodlama ajanları kaynak kodunu başkasının sunucularına gönderir. Ragon onu hiçbir yere göndermez: model GB10'unda çalışır ve Ragon'deki hiçbir şey dışarıya veri göndermez. Kullanım analizi yok, metrik yok, oturum açma yok, “anonim” çökme raporu yok. Bu da onu yükleme iznin olmayan kodlar için kullanılabilir kılar: müşteri işleri, düzenlemeye tabi veriler, yayımlanmamış ürünler. |
| `website/i18n/tr.json:62` · `why.li16` | Ayar yok: model, bağlam, çekirdekler ve spekülatif kod çözme GB10 için seçilmiştir. |
| `website/i18n/tr.json:80` · `features.p15` | Ask ve Work tek pencerede; GB10'da, Mac'te, Linux'ta veya Windows'ta: onaylı ajan oturumları, bir inceleme bölmesi, worktree'ler ve geri alma. |
| `website/i18n/tr.json:102` · `machines.h201` | Her GB10'da çalışır |
| `website/i18n/tr.json:103` · `machines.p02` | Hepsi aynı çipi, 128 GB birleşik belleği ve DGX OS 7'yi paylaşır, bu yüzden tek bir yükleyici hepsini kapsar. Ragon her gün ASUS Ascent GX10 üzerinde geliştirilir ve test edilir; diğerleri testlerle kapsanır. |
| `website/i18n/tr.json:105` · `faq.summary02` | GB10'a ihtiyacım var mı? |
| `website/i18n/tr.json:106` · `faq.p03` | Evet, modeli çalıştırmak için. Diğer bilgisayarların onu istemci olarak kullanır: Linux (Arm veya x86) ve macOS aynı kurulum komutuyla, Windows (Arm veya x86, önizleme) PowerShell satırıyla. |
| `website/i18n/tr.json:109` · `faq.summary08` | Makineden başka neye ihtiyacım var? |
| `website/i18n/tr.json:110` · `faq.p09` | Birlikte gelen işletim sistemi (DGX OS 7 ya da üretici sunuyorsa Ubuntu 24.04), NVIDIA Container Toolkit'li Docker, Python 3 ve Git. Düz Ubuntu'da neyin eksik olduğunu ragon-admin host check söyler. |
| `website/i18n/tr.json:114` · `faq.p13` | NVIDIA'nın 4 bitlik NVFP4 biçiminde Qwen3.8-27B, DFlash2 taslak modeliyle kendi motorumuz ragon-serve tarafından sunulur (SGLang, 0.9.x boyunca yedek olarak kalır); GB10 için seçilmiş ve ayarlanmıştır. Yaklaşık 20 GB ağırlık; model çalışırken makinenin belleğinin kabaca 38 GB'ı boş kalır. |
| `website/i18n/tr.json:116` · `cta.p02` | Kodun yazıldığı masada kalması gerektiğine inanıyorsan depoya yıldız ver: diğer GB10 sahipleri Ragon'i böyle bulur. |
| `website/i18n/tr.json:135` · `new.c2_p` | ragon-serve, GB10 üzerinde 262K bağlamda Qwen3.8-27B sunar, her düğüme özel bir Forgejo kurar ve Telegram Mini App doğrudan depolarınızda çalışır. |
| `website/i18n/tr.json:142` · `surfaces.r3_p` | JetBrains veya VS Code'u stdio MCP (ragon-admin mcp) üzerinden bağlayın ya da GB10'unuza Signal (Kendime Not), Telegram (Mini App depo çalışma alanıyla) ve Tailscale üzerinden Matrix ile mesaj gönderin. Her telefon köprüsü siz açana kadar kapalı kalır. |
| `website/i18n/ur.json:3` · `meta.description` | کوڈنگ ایجنٹ، چیٹ اسسٹنٹ اور ڈیسک ٹاپ ایپ، سب کچھ مکمل طور پر آپ کے اپنے GB10 پر چلتا ہے۔ نہ کلاؤڈ۔ نہ اکاؤنٹ۔ نہ API بل۔ نہ ٹیلی میٹری۔ |
| `website/i18n/ur.json:5` · `meta.og_description` | کوڈنگ ایجنٹ، چیٹ اسسٹنٹ اور ڈیسک ٹاپ ایپ، سب کچھ مکمل طور پر آپ کے اپنے GB10 پر چلتا ہے۔ نہ کلاؤڈ۔ نہ اکاؤنٹ۔ نہ API بل۔ نہ ٹیلی میٹری۔ |
| `website/i18n/ur.json:18` · `install.p02` | کوڈنگ ایجنٹ، چیٹ اسسٹنٹ اور ڈیسک ٹاپ ایپ، سب کچھ مکمل طور پر آپ کے اپنے GB10 پر چلتا ہے۔ نہ کلاؤڈ۔ نہ اکاؤنٹ۔ نہ API بل۔ نہ ٹیلی میٹری۔ |
| `website/i18n/ur.json:22` · `install.p06` | NVIDIA DGX Spark اور ہر GB10 مشین پر چلتا ہے۔ اسکرپٹ ہر ڈاؤن لوڈ کو ریلیز کے چیک سمز سے جانچتا ہے اور ہر sudo کمانڈ چلانے سے پہلے دکھاتا ہے۔ چاہیں تو پہلے اسے پڑھ لیں۔ |
| `website/i18n/ur.json:24` · `install.p08` | آپ کے باقی کمپیوٹر مقامی نیٹ ورک پر GB10 کا ماڈل استعمال کرتے ہیں۔ Mac یا کسی دوسری Linux مشین پر اوپر والی وہی کمانڈ ragon کلائنٹ انسٹال کرتی ہے؛ وہ GB10 کو خود ڈھونڈ لیتا ہے۔ |
| `website/i18n/ur.json:27` · `install.p12` | PowerShell میں۔ یہ ایڈمنسٹریٹر کے حقوق کے بغیر انسٹال ہوتا ہے، پھر Windows ایک بار ایجنٹ کا سینڈ باکس سیٹ اپ کرنے کو کہتا ہے۔ ابھی دستخط شدہ نہیں، اس لیے Smart App Control بند ہونا چاہیے۔ اسکرپٹ پڑھیں۔ |
| `website/i18n/ur.json:31` · `new.p02` | Ragon کی ڈیسک ٹاپ ایپ Ask اور Work کو ایک ہی ونڈو میں رکھتی ہے۔ Work ایجنٹ سیشنز کے لیے مکمل ورک بینچ ہے: فائلوں، اسکلز اور کمانڈز والا کمپوزر، اسٹیج کرنے، واپس لینے اور کمٹ کرنے کے لیے ریویو پین، ورک ٹریز، ٹرمینل ٹیبز، اور تھریڈ کے ساتھ فائل ٹری اور فائل ٹیبز۔ آپ کے باقی کمپیوٹروں پر یہ آپ کے GB10 کا کلائنٹ ہے، جسے یہ مقامی نیٹ ورک پر ڈھونڈ لیتی ہے۔ |
| `website/i18n/ur.json:35` · `new.p06` | GB10 پر ragon_&lt;version&gt;_arm64.deb ایپ، اس کی لانچر انٹری اور ragon-app کمانڈ انسٹال کرتا ہے، ساتھ وہ سینڈ باکس پروفائل جس کی اسے ضرورت ہے: |
| `website/i18n/ur.json:46` · `proof.p02` | کلاؤڈ کوڈنگ ایجنٹ آپ کا سورس کوڈ کسی اور کے سرورز پر بھیجتے ہیں۔ Ragon اسے کہیں نہیں بھیجتا: ماڈل آپ کے GB10 پر چلتا ہے، اور Ragon میں کچھ بھی باہر رابطہ نہیں کرتا۔ نہ استعمال کے اعداد و شمار، نہ میٹرکس، نہ سائن اِن، نہ “گمنام” کریش رپورٹس۔ اسی لیے یہ اس کوڈ کے لیے قابل استعمال ہے جو آپ اپ لوڈ نہیں کر سکتے: کلائنٹ کا کام، ریگولیٹڈ ڈیٹا، غیر جاری شدہ پروڈکٹس۔ |
| `website/i18n/ur.json:62` · `why.li16` | ٹیوننگ نہیں: ماڈل، سیاق، کرنلز اور اسپیکولیٹو ڈی کوڈنگ GB10 کے لیے چنے گئے ہیں۔ |
| `website/i18n/ur.json:80` · `features.p15` | Ask اور Work ایک ونڈو میں، GB10، Mac، Linux یا Windows پر: منظوریوں، ریویو پین، ورک ٹریز اور انڈو کے ساتھ ایجنٹ سیشنز۔ |
| `website/i18n/ur.json:102` · `machines.h201` | ہر GB10 پر چلتا ہے |
| `website/i18n/ur.json:103` · `machines.p02` | ان میں چپ، 128 GB یونیفائیڈ میموری اور DGX OS 7 مشترک ہیں، اس لیے ایک انسٹالر سب کو سنبھالتا ہے۔ Ragon روزانہ ASUS Ascent GX10 پر تیار اور ٹیسٹ ہوتا ہے؛ باقی ٹیسٹوں سے کور ہیں۔ |
| `website/i18n/ur.json:105` · `faq.summary02` | کیا مجھے GB10 چاہیے؟ |
| `website/i18n/ur.json:106` · `faq.p03` | ہاں، ماڈل چلانے کے لیے۔ آپ کے باقی کمپیوٹر اسے کلائنٹ کے طور پر استعمال کرتے ہیں: Linux (Arm یا x86) اور macOS اسی انسٹال کمانڈ سے، Windows (Arm یا x86، پری ویو) PowerShell والی لائن سے۔ |
| `website/i18n/ur.json:109` · `faq.summary08` | مشین کے علاوہ مجھے کیا چاہیے؟ |
| `website/i18n/ur.json:110` · `faq.p09` | وہ OS جو اس کے ساتھ آتا ہے (DGX OS 7، یا Ubuntu 24.04 جہاں وینڈر دیتا ہے)، NVIDIA Container Toolkit کے ساتھ Docker، Python 3 اور Git۔ سادہ Ubuntu پر ragon-admin host check بتاتا ہے کہ کیا کم ہے۔ |
| `website/i18n/ur.json:114` · `faq.p13` | Qwen3.8-27B، NVIDIA کے 4-بٹ NVFP4 فارمیٹ میں، ہمارے انجن ragon-serve سے DFlash2 ڈرافٹر کے ساتھ پیش کیا جاتا ہے (پورے 0.9.x میں SGLang فال بیک کے طور پر رہتا ہے)، GB10 کے لیے چنا اور ٹیون کیا گیا۔ ویٹس تقریباً 20 GB؛ چلتے وقت مشین کی میموری میں سے تقریباً 38 GB آزاد رہتی ہے۔ |
| `website/i18n/ur.json:116` · `cta.p02` | اگر آپ سمجھتے ہیں کہ کوڈ اسی میز پر رہنا چاہیے جس پر لکھا گیا، تو ریپوزٹری کو اسٹار کریں: اسی طرح دوسرے GB10 مالکان کو Ragon ملتا ہے۔ |
| `website/i18n/ur.json:135` · `new.c2_p` | ragon-serve GB10 پر 262K سیاق و سباق کے ساتھ Qwen3.8-27B چلاتا ہے، ہر نوڈ کو نجی Forgejo ملتا ہے، اور Telegram Mini App براہِ راست آپ کی ریپوزٹریز پر کام کرتی ہے۔ |
| `website/i18n/ur.json:142` · `surfaces.r3_p` | stdio MCP (ragon-admin mcp) کے ذریعے JetBrains یا VS Code جوڑیں، یا Signal (Note to Self)، Telegram (Mini App ریپوزٹری ورک بینچ کے ساتھ) اور Tailscale پر Matrix سے اپنے GB10 کو پیغام بھیجیں۔ ہر فون برج اس وقت تک بند رہتا ہے جب تک آپ اسے آن نہیں کرتے۔ |
| `website/i18n/vi.json:3` · `meta.description` | Một tác tử lập trình, một trợ lý trò chuyện và một ứng dụng desktop, chạy hoàn toàn trên GB10 của chính bạn. Không đám mây. Không tài khoản. Không hóa đơn API. Không telemetry. |
| `website/i18n/vi.json:5` · `meta.og_description` | Một tác tử lập trình, một trợ lý trò chuyện và một ứng dụng desktop, chạy hoàn toàn trên GB10 của chính bạn. Không đám mây. Không tài khoản. Không hóa đơn API. Không telemetry. |
| `website/i18n/vi.json:18` · `install.p02` | Một tác tử lập trình, một trợ lý trò chuyện và một ứng dụng desktop, chạy hoàn toàn trên GB10 của chính bạn. Không đám mây. Không tài khoản. Không hóa đơn API. Không telemetry. |
| `website/i18n/vi.json:22` · `install.p06` | Chạy trên NVIDIA DGX Spark và mọi máy GB10. Script xác minh từng tệp tải về theo checksum của bản phát hành và in ra từng lệnh sudo trước khi chạy. Nếu muốn, bạn có thể đọc script trước. |
| `website/i18n/vi.json:24` · `install.p08` | Các máy tính khác của bạn dùng mô hình trên GB10 qua mạng cục bộ. Trên Mac hoặc một máy Linux khác, cũng chính lệnh ở trên sẽ cài máy khách ragon; nó tự tìm thấy GB10. |
| `website/i18n/vi.json:27` · `install.p12` | Chạy trong PowerShell. Cài đặt không cần quyền quản trị, sau đó Windows hỏi một lần để thiết lập sandbox của tác tử. Chưa được ký, nên phải tắt Smart App Control. Đọc script. |
| `website/i18n/vi.json:31` · `new.p02` | Ứng dụng desktop của Ragon gộp Ask và Work trong một cửa sổ. Work là bàn làm việc đầy đủ cho các phiên tác tử: ô soạn với tệp, kỹ năng và lệnh, khung xem xét để stage, hoàn tác và commit, worktree, các tab terminal, cùng cây tệp và tab tệp bên cạnh luồng hội thoại. Trên các máy khác của bạn, nó là máy khách của GB10 và tự tìm thấy GB10 trên mạng cục bộ. |
| `website/i18n/vi.json:35` · `new.p06` | Trên GB10, ragon_&lt;version&gt;_arm64.deb cài ứng dụng, mục khởi chạy của nó và lệnh ragon-app, cùng hồ sơ sandbox cần thiết: |
| `website/i18n/vi.json:46` · `proof.p02` | Các tác tử lập trình trên đám mây gửi mã nguồn của bạn lên máy chủ của người khác. Ragon không gửi đi đâu cả: mô hình chạy trên GB10 của bạn, và không có gì trong Ragon tự kết nối về máy chủ bên ngoài. Không phân tích sử dụng, không số liệu đo đạc, không đăng nhập, không báo cáo lỗi "ẩn danh". Nhờ vậy bạn dùng được cho mã không được phép tải lên: việc của khách hàng, dữ liệu chịu quản lý, sản phẩm chưa phát hành. |
| `website/i18n/vi.json:62` · `why.li16` | Không cần tinh chỉnh: mô hình, ngữ cảnh, kernel và giải mã suy đoán đều đã được chọn cho GB10. |
| `website/i18n/vi.json:80` · `features.p15` | Ask và Work trong một cửa sổ, trên GB10, Mac, Linux hoặc Windows: phiên tác tử có phê duyệt, khung xem xét, worktree và hoàn tác. |
| `website/i18n/vi.json:102` · `machines.h201` | Chạy trên mọi máy GB10 |
| `website/i18n/vi.json:103` · `machines.p02` | Chúng dùng chung con chip, 128 GB bộ nhớ hợp nhất và DGX OS 7, nên một trình cài đặt bao phủ tất cả. Ragon được phát triển và kiểm thử hằng ngày trên ASUS Ascent GX10; các máy còn lại được bao phủ bằng kiểm thử. |
| `website/i18n/vi.json:105` · `faq.summary02` | Tôi có cần GB10 không? |
| `website/i18n/vi.json:106` · `faq.p03` | Có, để chạy mô hình. Các máy tính khác của bạn dùng nó như máy khách: Linux (Arm hoặc x86) và macOS với cùng lệnh cài đặt, Windows (Arm hoặc x86, bản xem trước) với dòng PowerShell. |
| `website/i18n/vi.json:109` · `faq.summary08` | Ngoài máy này tôi cần gì nữa? |
| `website/i18n/vi.json:110` · `faq.p09` | Hệ điều hành đi kèm máy (DGX OS 7, hoặc Ubuntu 24.04 nếu nhà cung cấp có hỗ trợ), Docker với NVIDIA Container Toolkit, Python 3 và Git. Trên Ubuntu thường, ragon-admin host check sẽ cho bạn biết còn thiếu gì. |
| `website/i18n/vi.json:114` · `faq.p13` | Qwen3.8-27B ở định dạng NVFP4 4-bit của NVIDIA, phục vụ bởi công cụ ragon-serve của chúng tôi với bộ nháp DFlash2 (SGLang vẫn là phương án dự phòng trong suốt 0.9.x), được chọn và tinh chỉnh cho GB10. Trọng số khoảng 20 GB; còn khoảng 38 GB bộ nhớ của máy vẫn trống trong lúc nó phục vụ. |
| `website/i18n/vi.json:116` · `cta.p02` | Nếu bạn tin rằng mã nên ở lại trên chiếc bàn nơi nó được viết ra, hãy gắn sao cho kho mã: đó là cách những người dùng GB10 khác tìm thấy Ragon. |
| `website/i18n/vi.json:135` · `new.c2_p` | ragon-serve phục vụ Qwen3.8-27B trên GB10 ở ngữ cảnh 262K, mỗi node có Forgejo riêng và Telegram Mini App làm việc trực tiếp trên kho mã của bạn. |
| `website/i18n/vi.json:142` · `surfaces.r3_p` | Kết nối JetBrains hoặc VS Code qua stdio MCP (ragon-admin mcp), hoặc nhắn cho GB10 từ Signal (Ghi chú cho chính mình), Telegram (với bàn làm việc kho mã Mini App) và Matrix qua Tailscale. Mọi cầu nối điện thoại đều tắt cho đến khi bạn bật lên. |
| `website/i18n/zh.json:3` · `meta.description` | 编程智能体、聊天助手和桌面应用，全部完整运行在你自己的 GB10 上。无云。无账号。无 API 账单。无遥测。 |
| `website/i18n/zh.json:5` · `meta.og_description` | 编程智能体、聊天助手和桌面应用，全部完整运行在你自己的 GB10 上。无云。无账号。无 API 账单。无遥测。 |
| `website/i18n/zh.json:18` · `install.p02` | 编程智能体、聊天助手和桌面应用，全部完整运行在你自己的 GB10 上。无云。无账号。无 API 账单。无遥测。 |
| `website/i18n/zh.json:22` · `install.p06` | 适用于 NVIDIA DGX Spark 和所有 GB10 机器。脚本会对照发布版的校验和验证每个下载，并在运行每条 sudo 命令之前先打印出来。想看的话，可以先读一下脚本。 |
| `website/i18n/zh.json:24` · `install.p08` | 你的其他电脑通过本地网络使用 GB10 上的模型。在 Mac 或另一台 Linux 机器上，运行上面同一条命令即可安装 ragon 客户端，它会自动找到 GB10。 |
| `website/i18n/zh.json:27` · `install.p12` | 在 PowerShell 中运行。无需管理员权限即可安装，之后 Windows 会询问一次，以设置智能体的沙箱。尚未签名，因此必须关闭智能应用控制（Smart App Control）。阅读脚本。 |
| `website/i18n/zh.json:31` · `new.p02` | Ragon 的桌面应用把 Ask 和 Work 放在同一个窗口里。Work 是一个完整的智能体会话工作台：带文件、技能和命令的输入框，可暂存、还原和提交的审阅面板，工作树，终端标签页，以及对话旁边的文件树和文件标签页。在你的其他电脑上，它是 GB10 的客户端，会在本地网络中自动找到 GB10。 |
| `website/i18n/zh.json:35` · `new.p06` | 在 GB10 上，ragon_&lt;version&gt;_arm64.deb 会安装该应用、它的启动器条目和 ragon-app 命令，以及所需的沙箱配置文件： |
| `website/i18n/zh.json:46` · `proof.p02` | 云端编程智能体会把你的源代码发送到别人的服务器。Ragon 哪儿也不发：模型运行在你的 GB10 上，Ragon 里没有任何东西会回传数据。没有使用统计，没有指标，没有登录，也没有“匿名”崩溃报告。因此它可以用于你无权上传的代码：客户项目、受监管的数据、未发布的产品。 |
| `website/i18n/zh.json:62` · `why.li16` | 无需调优：模型、上下文、内核和推测解码都已针对 GB10 选定。 |
| `website/i18n/zh.json:80` · `features.p15` | Ask 和 Work 合在一个窗口里，可用于 GB10、Mac、Linux 或 Windows：带审批的智能体会话、审阅面板、工作树和撤销。 |
| `website/i18n/zh.json:102` · `machines.h201` | 适用于每一台 GB10 |
| `website/i18n/zh.json:103` · `machines.p02` | 它们共用同一颗芯片、128 GB 统一内存和 DGX OS 7，所以一个安装程序就能覆盖全部。Ragon 每天都在华硕 Ascent GX10 上开发和测试；其他机型由测试覆盖。 |
| `website/i18n/zh.json:105` · `faq.summary02` | 我必须有 GB10 吗？ |
| `website/i18n/zh.json:106` · `faq.p03` | 运行模型需要。你的其他电脑则作为客户端使用它：Linux（Arm 或 x86）和 macOS 用同一条安装命令，Windows（Arm 或 x86，预览版）用那一行 PowerShell 命令。 |
| `website/i18n/zh.json:109` · `faq.summary08` | 除了这台机器，我还需要什么？ |
| `website/i18n/zh.json:110` · `faq.p09` | 它自带的操作系统（DGX OS 7，或厂商提供时的 Ubuntu 24.04）、装有 NVIDIA Container Toolkit 的 Docker、Python 3 和 Git。在普通 Ubuntu 上，ragon-admin host check 会告诉你缺什么。 |
| `website/i18n/zh.json:114` · `faq.p13` | NVIDIA 4 位 NVFP4 格式的 Qwen3.8-27B，由我们的引擎 ragon-serve 搭配 DFlash2 草稿模型提供服务（整个 0.9.x 期间 SGLang 仍作为备用），专为 GB10 选定并调优。权重约 20 GB；服务期间机器内存仍有约 38 GB 空闲。 |
| `website/i18n/zh.json:116` · `cta.p02` | 如果你也认为代码应该留在写下它的那张桌子上，请给仓库点个星：其他 GB10 用户就是这样发现 Ragon 的。 |
| `website/i18n/zh.json:135` · `new.c2_p` | ragon-serve 在 GB10 上以 262K 上下文服务 Qwen3.8-27B，每个节点配备私有 Forgejo，Telegram 小程序可直接操作你的代码仓库。 |
| `website/i18n/zh.json:142` · `surfaces.r3_p` | 通过 stdio MCP（ragon-admin mcp）连接 JetBrains 或 VS Code，或从 Signal（备忘录）、Telegram（含小程序仓库工作台）与 Tailscale 上的 Matrix 向 GB10 发送消息。所有手机桥接默认关闭，直至你主动开启。 |

### A.3 Documentation, README, metadata and release copy

| File and line | Current wording |
| --- | --- |
| `README.md:1` | Ragon is an open-source coding agent that runs entirely on a desk-side NVIDIA GB10 machine, with no cloud. |
| `README.md:13` | app, running entirely on your own GB10. No cloud. No account. No API bill. No telemetry. |
| `README.md:19` | ![Runs on any GB10](#runs-on-every-gb10) |
| `README.md:46` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `README.md:49` | On a GB10 you can start it and leave: it asks for your sudo password once, at the start (and |
| `README.md:58` | Works on the **NVIDIA DGX Spark** and every GB10 machine from Acer, ASUS, Dell, Gigabyte, HP, Lenovo |
| `README.md:63` | silicon or Intel). It installs the client, which uses the model on your GB10 over your network. |
| `README.md:68` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `README.md:78` | Install Ragon on this GB10 from https://github.com/dreamference/ragon (one-line installer in the README), then run ragon-admin server start. |
| `README.md:118` | model runs on your GB10, and nothing in Ragon phones home. No usage analytics, no metrics, no |
| `README.md:150` | chosen for the GB10 already. |
| `README.md:151` | - **It won't freeze your machine.** On a GB10 the GPU and the system share one pool of memory, and an |
| `README.md:154` | - **Your other machines find it.** Run `ragon-admin node enable` on the GB10, install the same |
| `README.md:155` | script on a Linux laptop or a Mac on your network, and `ragon` there finds the GB10 by itself. |
| `README.md:171` | ## Runs on every GB10 |
| `README.md:173` | NVIDIA DGX Spark · Acer Veriton GN100 · ASUS Ascent GX10 · Dell Pro Max with GB10 · Gigabyte AI TOP |
| `README.md:176` | They share the chip, the 128 GB of unified memory and DGX OS 7, so one installer covers them all. |
| `README.md:181` | **Do I need a GB10?** Yes, to run the model. Your other computers use it as clients: Linux |
| `README.md:193` | **What do I need besides the machine?** The OS it ships with (DGX OS 7, or Ubuntu 24.04 where the |
| `README.md:194` | vendor offers it), Docker with the NVIDIA Container Toolkit, Python 3 and Git. On plain Ubuntu, |
| `README.md:225` | Ragon serves one model, chosen and tuned for the GB10: **Qwen3.8-27B** in NVIDIA's 4-bit NVFP4 |
| `README.md:283` | other GB10 owners find Ragon. |
| `README.md:308` | NVIDIA, GB10, DGX and DGX Spark are trademarks of NVIDIA Corporation. Qwen is a trademark of |
| `mkdocs.yml:3` | site_description: Ragon is an open-source coding agent that runs entirely on a desk-side NVIDIA GB10 machine, with no cloud. |
| `docs/apps/desktop/install.md:12` | curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh ｜ bash |
| `docs/apps/desktop/install.md:16` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `docs/apps/desktop/install.md:34` | asks for none, and neither does this. It needs `dpkg-deb`, which Debian and Ubuntu have; the |
| `docs/apps/desktop/install.md:51` | The release job builds the `.deb` for arm64 (a GB10) only. On a release without one for your |
| `docs/apps/desktop/install.md:52` | machine, the installer installs the client and says the release has no app for it. The `.deb` |
| `docs/apps/desktop/install.md:117` | Work run the `ragon` bundled in the app against the model of the GB10 on your network. It finds the |
| `docs/apps/desktop/install.md:118` | GB10 the way `ragon` does (the node must have run `ragon-admin node enable`); with several on the |
| `docs/apps/desktop/install.md:129` | The first time the app looks for your GB10, macOS asks whether Ragon may find devices on your |
| `docs/apps/overview.md:3` | Besides the terminal, Ragon answers in three places. All of them use the model on your GB10. |
| `docs/community/faq.md:5` | ### Is a GB10 needed? {#do-i-need-a-gb10} |
| `docs/community/faq.md:9` | ### What is needed besides the machine? {#what-do-i-need-besides-the-machine} |
| `docs/community/faq.md:11` | The OS it ships with (DGX OS 7, or Ubuntu 24.04 where the vendor offers it), Docker with the NVIDIA Container Toolkit, Python 3 and Git. On plain Ubuntu, `ragon-admin host check` tells you what is missing. See Prerequisites. |
| `docs/community/faq.md:15` | By default Qwen3.8-27B with a 262K-token context. The registry and how to change the model are on Model server. |
| `docs/community/roadmap.md:13` | settings pages), setting up more GB10s (`ragon-admin node provision`), and observation masking with |
| `docs/compare/ollama.md:8` | Ragon is an open-source coding agent that runs entirely on a desk-side NVIDIA GB10 machine, with no cloud. Ollama runs models locally and provides an API for applications and integrations for coding agents. Ragon overview, Ollama overview. |
| `docs/compare/ollama.md:15` | ｜ Model choice ｜ Ragon serves its default coding model on GB10 through ragon-serve. Models ｜ Ollama's model library includes models for coding, vision, embeddings, and reasoning. Ollama documentation ｜ |
| `docs/compare/ollama.md:16` | ｜ Cloud access ｜ Ragon sends model prompts to the GB10 and offers an air-gapped mode that isolates the agent's sandboxed commands from the network. Terminal agent, Privacy & security ｜ Ollama supports local and cloud inference. Its local-only mode turns off cloud models and web search. API introduction, Local FAQ ｜ |
| `docs/get-started/installation.md:5` | installs the prebuilt binaries and, on a GB10, everything else, unattended: `ragon-admin`, the |
| `docs/get-started/installation.md:18` | - **Any NVIDIA GB10 machine**: the DGX Spark, or the Acer Veriton GN100, ASUS Ascent GX10, Dell |
| `docs/get-started/installation.md:19` | Pro Max with GB10, Gigabyte AI TOP ATOM, HP ZGX Nano, Lenovo ThinkStation PGX or MSI EdgeXpert. |
| `docs/get-started/installation.md:20` | All have the same chip and 128 GB of unified memory, and ship DGX OS 7 (Ubuntu 24.04 underneath); |
| `docs/get-started/installation.md:23` | - **Docker with the NVIDIA Container Toolkit.** The model server runs in a container. DGX OS |
| `docs/get-started/installation.md:133` | Your other computers can use the GB10's model. On the GB10, let them find it: |
| `docs/get-started/installation.md:139` | !!! warning "A GB10 on Wi-Fi: turn power saving off" |
| `docs/get-started/installation.md:141` | by default, loses most of it: with it on, up to ~80% of the queries to a GB10 went unanswered |
| `docs/get-started/installation.md:150` | ```bash |
| `docs/get-started/installation.md:152` | cd ~/my-project && ragon |
| `docs/get-started/installation.md:159` | ```powershell |
| `docs/get-started/installation.md:160` | irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 ｜ iex |
| `docs/get-started/installation.md:163` | A Mac is never installed as a node. `ragon` finds the GB10 on the network by itself and asks before |
| `docs/get-started/installation.md:167` | On Windows, `install.ps1` installs the client into `%LOCALAPPDATA%\Programs\Ragon\bin` and |
| `docs/get-started/quickstart.md:3` | Pick the path that matches what you have. Each one starts from a GB10 with Ragon installed, or shows you how to get there. |
| `docs/get-started/quickstart.md:7` | -   **Install Ragon on a GB10** |
| `docs/get-started/quickstart.md:25` | -   **Use the GB10 from your laptop** |
| `docs/index.md:5` | description: Ragon is an open-source coding agent that runs entirely on a desk-side NVIDIA GB10 machine, with no cloud. |
| `docs/index.md:10` | Ragon is an open-source coding agent that runs entirely on a desk-side NVIDIA GB10 machine, with no cloud. |
| `docs/index.md:15` | GB10 machine, into a private AI that codes, searches and answers for you, with no account, no API |
| `docs/index.md:28` | Install a release on a GB10, load the model and start your first session. |
| `docs/index.md:75` | Ragon serves a strong open model on one GB10 machine (128 GB of unified memory) and puts its |
| `docs/index.md:82` | ｜ Installation ｜ You have a GB10 and want Ragon on it ｜ The GB10 ｜ |
| `docs/index.md:83` | ｜ Terminal agent ｜ You work in a repository from a shell ｜ The GB10, or a laptop that uses its model ｜ |
| `docs/index.md:85` | ｜ Phone messengers ｜ You want to ask from your phone ｜ Signal, Matrix, Telegram or Discord, answered by the GB10 ｜ |
| `docs/index.md:86` | ｜ Night Shift ｜ You want queued tasks done overnight ｜ The GB10, while you are away ｜ |
| `docs/index.md:92` | - **Confidential, and you can prove it.** Inference runs on your GB10, nothing in Ragon phones |
| `docs/index.md:96` | - **Fast, with no rate limits.** The default model, Qwen3.8-27B with speculative decoding, runs on a GB10 with a |
| `docs/index.md:99` | machine: on the GB10 the GPU and the system share one pool of memory, so Ragon checks the host |
| `docs/local-coding-agent.md:3` | description: Ragon is an open-source coding agent that runs entirely on a desk-side NVIDIA GB10 machine, with no cloud. |
| `docs/local-coding-agent.md:8` | Ragon is an open-source coding agent that runs entirely on a desk-side NVIDIA GB10 machine, with no cloud. A check that ships with it (`ragon-admin audit egress`) counts 0 connections to the vendor during a real session. |
| `docs/local-coding-agent.md:24` | - How do you install it on a GB10 machine? |
| `docs/models/overview.md:4` | settings it runs with on a GB10. Choosing a model chooses all of its settings, so there is nothing |
| `docs/models/overview.md:36` | ragon-engine, written for this one model on the GB10. |
| `docs/models/overview.md:148` | Measured on a GB10, single-stream, with 12 draft tokens (`scripts/decode_speed.py`): |
| `docs/nodes/connect.md:1` | # Using a GB10 from another computer |
| `docs/nodes/connect.md:3` | `ragon` on a laptop can use the model on a GB10 in the same network. The GB10 is the *node*; the |
| `docs/nodes/connect.md:7` | On the GB10, once: |
| `docs/nodes/connect.md:39` | ## A second GB10 |
| `docs/nodes/connect.md:41` | Every GB10 is installed the same way and announces itself the same way; none is "primary". The one |
| `docs/nodes/connect.md:58` | changes are not sent. All of this was built and tested on a single GB10 playing both sides; it has |
| `docs/nodes/connect.md:63` | A new GB10 can be set up from the one you sit at, over the network or over the |
| `docs/nodes/connect.md:72` | unprovisioned GB10s it finds on the network. `--dry-run` connects and reads only, then says what |
| `docs/nodes/connect.md:75` | By default the model's files (about 22 GiB for the default model) are copied from the GB10 you run |
| `docs/nodes/connect.md:82` | The node fetches the public weights from Hugging Face, at the exact revision your own GB10 holds, |
| `docs/nodes/connect.md:85` | from your GB10. If two machines are provisioned in one command and the download keeps failing on |
| `docs/nodes/overview.md:3` | A **node** is a machine that serves Ragon's model: your GB10. Every other computer that uses it is a **client**. |
| `docs/nodes/overview.md:7` | - **Connect from another computer**: a laptop, a second GB10, or a node set up from far away. |
| `docs/nodes/overview.md:9` | - **Away from home**: reach the GB10 from anywhere without opening a port on your router. |
| `docs/nodes/remote.md:3` | By default your GB10 is reachable only on your own network. Remote access lets your laptop, your |
| `docs/nodes/remote.md:6` | GB10 itself controls. One small rented server, the *relay box*, helps devices find each other and |
| `docs/nodes/remote.md:12` | - A GB10 already set up as a node. |
| `docs/nodes/remote.md:21` | On the GB10, once: |
| `docs/nodes/remote.md:28` | The command sets up the control plane on the GB10, installs and configures the relay on the box |
| `docs/nodes/remote.md:29` | over SSH, opens a tunnel from the GB10 to the box and joins the GB10 to the overlay. It needs |
| `docs/nodes/remote.md:30` | `sudo` once on the GB10 (for the trust store and NetBird's client), so run it at a terminal where |
| `docs/nodes/remote.md:43` | longer reach the GB10. `ragon-admin remote remove` takes the relay and the tunnel down but keeps your |
| `docs/nodes/remote.md:46` | Nothing in remote access stores an address for a device: `ragon` and `ragon-admin` find the GB10 by |
| `docs/nodes/remote.md:51` | Devices must trust the GB10's control plane. By default it uses a certificate from its own |
| `docs/nodes/remote.md:56` | 1. Create an API token at Cloudflare that can edit DNS for your domain and save it, on the GB10, |
| `docs/nodes/remote.md:67` | The command also writes a DNS rule that lets only this GB10 obtain certificates for that name. |
| `docs/nodes/remote.md:71` | only reach the GB10 through it. Give the relay its own name and certificate: |
| `docs/nodes/remote.md:79` | back to the GB10's own certificates, run `ragon-admin remote certificate relay-off` and |
| `docs/nodes/remote.md:81` | and the days it has left. If a renewal fails, the GB10 sends the owner a notice instead of failing |
| `docs/nodes/remote.md:86` | Join is for computers that run `ragon`. On the GB10, on your home network: |
| `docs/nodes/remote.md:98` | It finds the GB10, proves the code both ways without sending it, installs NetBird and the |
| `docs/nodes/remote.md:100` | on `ragon` reaches the GB10 by its overlay name from anywhere. If several nodes answer, add |
| `docs/nodes/remote.md:106` | one-use setup key. On the GB10, make them: |
| `docs/nodes/remote.md:118` | Once the phone is in the overlay, the web UI can be opened at the GB10's overlay name, |
| `docs/nodes/remote.md:123` | For a computer or a second GB10 that is not on your network and has no `ragon` yet (a Linux machine |
| `docs/nodes/remote.md:124` | with `apt`), the GB10 writes a single command to a new file: |
| `docs/nodes/remote.md:137` | reach your GB10. |
| `docs/nodes/remote.md:142` | A new GB10 joined this way can then be set up from your GB10 over the overlay, as in |
| `docs/nodes/remote.md:145` | ## How do I check that a device reaches the GB10? |
| `docs/nodes/remote.md:150` | netbird status                 # "Connected", and the GB10 listed as a peer |
| `docs/nodes/remote.md:152` | ragon exec "say hello"         # on a computer that runs ragon: it finds the GB10 by its overlay name |
| `docs/nodes/remote.md:155` | On the GB10, `ragon-admin remote peers` lists the device, and `ragon-admin remote status` shows |
| `docs/nodes/remote.md:157` | A phone is checked by opening the web UI at the GB10's overlay name. |
| `docs/nodes/remote.md:161` | - **`ragon node remote join` finds no GB10:** the code is for a computer on |
| `docs/nodes/remote.md:162` | the *same network* as the GB10 and lasts ten minutes. Off the network, use the one-line join above. |
| `docs/nodes/remote.md:165` | - **The device joined but cannot reach the GB10:** run `ragon-admin remote status` on the GB10; the |
| `docs/nodes/remote.md:172` | ## How do I restart a hung GB10 from a distance? |
| `docs/nodes/remote.md:174` | A smart plug that your GB10's neighbour can reach on its network lets you cut power and restore |
| `docs/nodes/remote.md:176` | GB10's mains lead. Set it up first: |
| `docs/nodes/remote.md:180` | - Check once, in person, that the GB10 starts by itself when power returns (its firmware's |
| `docs/nodes/remote.md:183` | On the computer that can reach the plug (on a machine at another site this is the *other* GB10 there; it |
| `docs/nodes/remote.md:208` | The control plane runs on your GB10, not on NetBird's servers. See |
| `docs/nodes/troubleshooting.md:7` | -   **A laptop does not find the GB10** |
| `docs/nodes/troubleshooting.md:13` | -   **A device does not reach the GB10 from away** |
| `docs/nodes/troubleshooting.md:25` | -   **The GB10 hangs** |
| `docs/reference/admin.md:28` | ｜ `--model` ｜ Model name served on vLLM GB10 endpoint. ｜ |
| `docs/reference/admin.md:41` | ｜ `--model` ｜ Model name served on vLLM GB10 endpoint. ｜ |
| `docs/reference/admin.md:50` | Display local GB10 hardware & agent connection status. |
| `docs/reference/admin.md:80` | ｜ `--all` ｜ Pre-download all qualified GB10 models. ｜ |
| `docs/reference/admin.md:129` | Launch the local model server optimized for GB10 unified memory. |
| `docs/reference/admin.md:148` | ｜ `--moe-backend` ｜ Mixture-of-experts kernel backend (e.g. marlin, flashinfer-b12x); GB10 requires an SM121-safe choice. ｜ |
| `docs/reference/admin.md:149` | ｜ `--max-num-batched-tokens` ｜ Max tokens per batch for chunked prefill (GB10 optimization) ｜ |
| `docs/reference/admin.md:781` | Set up new GB10s from this one: install Ragon, the root half, the model, pairing, start (FLEET spec); re-run on paired nodes, it is the fleet update. |
| `docs/reference/admin.md:785` | ｜ `hosts` ｜ Host names, addresses or paired nodes; none lists unprovisioned GB10s on the network. ｜ |
| `docs/reference/architecture.md:3` | Ragon is a set of local services around one model server. Everything below runs on the GB10. |
| `docs/reference/architecture.md:46` | On the GB10 the GPU and the operating system share one pool of memory. A model load that |
| `docs/terminal/overview.md:6` | and explains what it did. Its prompts go to the model your GB10 serves, never to a cloud model. |
| `docs/terminal/overview.md:20` | 1. It finds the model server. On the GB10 that is the server on the same machine. On any other |
| `docs/terminal/overview.md:22` | address to type (see Using a GB10 from another computer). |
| `docs/terminal/overview.md:41` | ｜ **Local model, no account** ｜ Prompts go to the model your GB10 serves, and no account of any kind is needed. Usage analytics are switched off in the code. ｜ |
| `docs/terminal/overview.md:96` | -   **Using a GB10 from another computer** |
| `docs/terminal/overview.md:100` | Run `ragon` on a laptop with the model on your GB10. |
| `docs/terminal/troubleshooting.md:8` | - Reaching a GB10 from elsewhere: Away from home. |
| `website/src/next/sections/hero-machines.html:2` | NVIDIA · ASUS · Dell · Acer · Gigabyte · HP · Lenovo · MSI |
| `website/assets/og/main.svg:29` | Nothing leaves |
| `website/assets/og/main.svg:30` | the machine. |
| `website/assets/og/main.svg:32` | Ragon |
| `specs/DREAMFERENCE_RELEASE_0.9.9.md:63` | The 0.9.7 engine image is unchanged, so its limits are too: FP8 KV cache stays off by default and the 24-row speculative tree stays off. The limits of 0.9.0 still apply: models are served on a GB10 only, one model is served at a time, and the messenger bridges are off until you turn them on. |
| `docs/dev/release-notes.md:33` | {{TBD one sentence: what a user gets from this release, the most important change first}} |
| `docs/dev/release-notes.md:35` | ### What you get |
| `docs/dev/release-notes.md:40` | ### Known issues |
| `docs/dev/release-notes.md:42` | - **{{TBD what does not work or got worse}}.** {{TBD what to do about it}} |

## Appendix B. Install-box research

The two research reports are `scratch/reports/research-install-box.md` and `scratch/reports/research-install-box-viral.md`. The latter supplied a separate install-box draft. Its recommended variant informs §3 through platform tabs, a wrapped command, a clear post-copy prompt, a role-specific next step and verification links. The release roles in §3 govern which commands are selectable. The logo manifest in §4 governs asset use in the picker. A live terminal view can demonstrate the install path once its data and timing are verified. The optional hardware-fit checker and agent-prompt flow remain separate ideas.

The additional research found no direct measure of how often an install command is shared. Compare installer and desktop asset download counts over two weeks either side of rollout, recording the release date and launch activity alongside them. Downloads can include updates, re-runs and automation. Keep analytics out of the site and treat the count as a proxy for interest. The research reports retain the comparison sources and alternate designs.
