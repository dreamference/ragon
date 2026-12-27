# Site quality: the checks before and after every deploy

**The rule.** No version of the product site goes out without a rendered check before the publish, and every
deploy is followed by a quality check of the live site. A text check (strings, links, sizes) is not enough: the
check that counts opens the pages in a browser.

## Why

On 2026-11-30 the new front page went live with 24 of its 123 CSS classes unstyled. Their rules lived only in the
old page's `/style.css`; the new page links only `/next/next.css`. Every test passed because every test read text.
The change was rolled back the same evening. The checks below catch that build: each one fails on it and passes on
main (the proofs are in the job report of that day).

## The checks

| Check | Where it runs | What fails it |
|---|---|---|
| `website/src/site_static_check.py [SITE] [--skip DIR]` | the suite (`tests/test_site_static_check.py`), docs.yml before the upload, the builder | a class with no rule in the stylesheets its page links, an id nothing names, a linked stylesheet, script, icon or image missing from the build |
| `website/src/site_readme_check.py [REPO]` | the suite (`tests/test_site_readme.py`) | `README.md` differing from the built English front page in section order, headings, command blocks and terminal commands, numbers or button targets (law 10.15: change the README in the same landing) |
| the builder's gate (`WebsiteBuilder.check_front_styles`) | every `website_builder.py` run that writes the new page | the static check on the rendered new pages; it refuses to make the new page the front page (`FRONT_DEFAULT = "next"`, or the new page written into `website/`), and a preview build into another directory only warns |
| `scripts/site_quality.py TARGET` | docs.yml before the upload (`_site`), and the `verify` job after the deploy (the live URL) | rendered in headless Chrome at 1440x900 and 390x844 on `/`, `/de/`, `/ar/` (right to left) and one inner page (`/docs/`, else `/en/privacy/`) |

`site_quality.py` checks, per page and size: the stylesheet was applied (it loaded with rules; the body's
background and text colours are the design tokens, the body font and the h1 are not the browser defaults); no
horizontal scroll; every image fits its column and the viewport; the top bar is one row and not a bullet list; the
h1 is the largest text; no console error, uncaught exception or failed request; the h1's contrast is at least
4.5:1. It saves a full-page screenshot of each (`--out`, default `site-quality/`), prints one `FAIL` line per
failed rule and exits 1 (2 when it cannot run, for example no Chrome). TARGET is a built directory (served on a
free loopback port, stopped by pid) or a URL.

## The deploy

docs.yml: assemble `_site`, the static check, stamp the build (`website_builder.py --stamp <sha> _site` writes
`/build.txt` and a `<meta name="build">` in each page; the committed pages stay unstamped), the rendered check,
then the Pages upload and deploy. The `verify` job then waits (up to 20 minutes) until the live site serves that
build and runs `site_quality.py https://ragon.dreamference.ai/ --expect-build <sha>`. A failure turns the run red
and uploads the screenshots as the `site-quality-live` artifact. It never pushes and never reverts.

## Rolling back

`scripts/site_rollback.sh [--range A..B] [--branch main] [--worktree DIR]` reverts the newest commit on
`origin/main` that changed `website/` (or every such commit in the range) in a new worktree, rebuilds the pages,
commits as the docs team and prints the check and land commands. It never pushes: the rollback lands like any
other change.

## Hooks without a rule

A class or id that carries no style on purpose goes in `HOOK_CLASSES` or `HOOK_IDS` of `site_static_check.py`
with its reason. An id on a section, landmark or heading, or one that a link, label, ARIA attribute or script
names, needs no entry.

## Keeping README.md in step (law 10.15)

`README.md` closely matches the built English front page (`website/index.html`): the same section order,
headings, command blocks and terminal commands, numbers and button targets, apart from the short allowlist in `website/src/site_readme_check.py`
naming what GitHub Markdown cannot carry. Change the README in the same landing whenever you change the
front page.
