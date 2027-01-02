# Rust style for our own crates

Three rules for writing Rust here, so that a change is not spent arguing with the borrow checker (tracker #7361). `scripts/rust_style_score.py` counts what can be counted. **In 0.9.13 these rules are advice only:** they are written down and measured, and nothing of them fails a build, a suite, a review or a landing; they become active checks at the start of 0.9.14.

## What they cover

"Our crates" are every Cargo package of ours: `ragon-rs/` with the crates under it, `ragon-web-rs/`, `ragon-code-rs/`, `ragon-docs-rs/`, the smaller ones elsewhere in the repository (`contracts/`, `forge/`, `matrix/`, `sidecars/`), and the **new code a patch in `codex-patches/` adds**. The upstream `codex/` tree keeps upstream's style and is never touched; a patch's context lines keep it too.

From 0.9.14, a new file follows all three rules and in an existing file no count may rise (advisory in 0.9.13). Nothing is rewritten only for style before 0.9.14.

## 1. No explicit lifetime by default

Use owned types (`String`, `Vec<T>`, `PathBuf`), `.clone()`, or `Arc<T>` when one value really is shared.

```rust
// Wrong: every holder of `Session` now carries the lifetime too.
struct Session<'a> { user: &'a str }
fn open<'a>(user: &'a str) -> Session<'a> { Session { user } }

// Right: the struct owns what it keeps.
struct Session { user: String }
fn open(user: &str) -> Session { Session { user: user.to_owned() } }
```

Borrowing in a signature stays right where the compiler elides it (`fn len(name: &str) -> usize`); `'static` is not a lifetime parameter.

**The hot-path exception.** A borrow is allowed on a path where a measurement shows that the owned form costs something. Say which measurement in a comment starting `hot-path:`, on the line itself or in the comment block right above it:

```rust
// hot-path: tokenizer benchmark, owning the slices made a 40 MB log 2.3x slower
struct Token<'a> { text: &'a str }
```

A comment without a measurement is not an exception; the program only sees that text follows `hot-path:`, so the reviewer checks that it names one. The comment covers its own line or item head only, so a long `impl` block repeats it where the next lifetime is declared.

## 2. Indices for shared state, not `Rc<RefCell<..>>`

A graph, a tree or anything two parts change goes in a flat `Vec` (an arena) or a slotmap, and parts hold indices or keys. No self-referential structs.

```rust
// Wrong: borrow errors move to run time, as a panic.
struct Node { parent: Option<Rc<RefCell<Node>>>, children: Vec<Rc<RefCell<Node>>> }

// Right: one owner, plain indices.
struct Tree { nodes: Vec<Node> }
struct Node { parent: Option<usize>, children: Vec<usize> }
```

The same applies to test doubles: give the fake one owner and read its record back, or share it with `Arc<Mutex<..>>` when the code under test needs `Send`.

## 3. Errors: `anyhow` in programs, `thiserror` in libraries

A program (`main` and what only it calls) returns `anyhow::Result` and adds context. A library has a typed error that callers can match, derived with `thiserror`. Neither writes `impl From<..>` for an error by hand.

```rust
// Wrong
enum StoreError { Io(io::Error) }
impl From<io::Error> for StoreError { fn from(e: io::Error) -> Self { Self::Io(e) } }

// Right (library)
#[derive(Debug, thiserror::Error)]
enum StoreError {
    #[error("reading the store")]
    Io(#[from] io::Error),
}

// Right (program)
let text = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
```

A crate that does not have `anyhow` or `thiserror` yet gets it only with the licence check and the lock-file rule of [codex-build.md](codex-build.md). Until then, do not add a hand-written `From`: map the error where it happens (`.map_err(StoreError::Io)?`).

## Ride along

A repair that is fighting the borrow checker for a **second** round switches that code to the owned form instead of trying a third time.

## The counts

```bash
python3 scripts/rust_style_score.py > rust-style.json   # per crate and per file; one line on stderr
```

It needs Python 3.11 and nothing else. It reads the text (comments and strings skipped), it does not compile: a lifetime written by a macro is not seen, and a type counts as an error type by its name, its `Error` derive or impl, or its use as a `Result`'s error.

`tests/test_rust_style.py` holds the counter's fixture unit tests and the baseline ratchet (`test_no_rust_style_count_rises_above_the_baseline` against `tests/rust_style_baseline.json`: no existing file's count may rise, and a file missing from it must be at zero). In 0.9.13 the baseline ratchet is **switched off by default** behind the `rust_style_ratchet` marker so that rising counts never fail the default or release suite; run it explicitly when checking a change:

```bash
pytest -m rust_style_ratchet tests/test_rust_style.py   # or RAGON_RUST_STYLE_RATCHET=1
```

At the start of 0.9.14 the guard comes off and the ratchet runs in the default suite. After removing counts, lower the baseline:

```bash
python3 scripts/rust_style_score.py --write-baseline tests/rust_style_baseline.json > /dev/null
```

Moving code from one file to another moves its counts with it: switch the moved code to the owned form, or regenerate the baseline and say why in the commit.
