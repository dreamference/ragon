# Release notes

A release's notes say what the user gets: one plain line per change, the benefit first, the mechanism (if at all)
after it. Users read the first line of each item and stop; an item that starts with a component name tells them
nothing. The text is the part of `specs/DREAMFERENCE_RELEASE_<version>.md` between its first two lines that are
`---` alone, and `scripts/release_notes.py --version <version>` checks it (it refuses one that still holds `{{TBD`
or `VARIANT`).

The translations and the full draft that must come a day before a planned tag: [release-runbook.md](release-runbook.md).

## The rules

1. **One line per change, the benefit first.** "A long conversation answers again in 0.4 s after an hour away",
   not "the KV evictor gained a host tier". A second sentence may say how, or what to do.
2. **A number names how it was measured.** Machine, build, model files, prompts, repetitions and the command, or a
   link to the page that has them ([Run the benchmarks yourself](../run-benchmarks.md)); with whether the output
   matched the reference.
3. **What got worse is said as plainly as what got better**, under "Known issues", with what to do about it.
4. **Nothing outside the repository is cited**: no ticket, chat or paper; the notes stand on their own.

## The template

Copy it into `specs/DREAMFERENCE_RELEASE_<version>.md` and replace every `{{TBD ...}}`; `release_notes.py`
refuses the file while one is left.

```markdown
# Ragon <version> — release notes

{{TBD one line for the people who make the release: what this release is, and its base}}

---

## Ragon <version>

{{TBD one sentence: what a user gets from this release, the most important change first}}

### What you get

- **{{TBD the benefit, in the user's words}}.** {{TBD how, or what to do, in one sentence; a number names its
  machine and command}}

### Known issues

- **{{TBD what does not work or got worse}}.** {{TBD what to do about it}}

---

{{TBD the release checklist, for the people who make the release}}
```
