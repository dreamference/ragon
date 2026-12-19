# Advisor (preview)

SKELETON. Structure and limits only. Every number on this page is a `TODO(report)` marker that names the
report that will supply it; nothing here is measured yet, and the page makes no comparison with any public figure.

## What it is

The Advisor is a second, larger model that Ragon asks for advice after a failure. Two boxes hold one model
between them, one half on each, and answer the same API as a normal node. It starts as a first-version
service: advice after a failure, from the summary, the patch and the test output Ragon sends.

- When Ragon asks: on request with `/advisor <question>`, and by itself when the same test still fails after
  two fix attempts. Night Shift also gives a failed task advice and a retry.
- What the user sees: a short "Advisor" line in the session (when it was asked, what it said). Advice is shown
  in a few lines and Ragon then applies it. The Admin page shows pair state, queue and history.
- What stays local: every call is recorded on the machine only (when, how long, whether the retry passed).
  Nothing leaves the machine. Advice that led to a pass is kept on the node, per project.

## What you need

- Two paired nodes of the first supported kind (a network pair of Spark-class boxes). Later kinds are not
  covered here.
- The two boxes are paired through the existing node pairing and keys. The link between them is always encrypted.
- Disk for each box's half of the model: TODO(P-load report): size per box.
- Memory: the Advisor may use nearly all of each box's memory while it is loaded. TODO(P-load report): memory per box.
- A link that setup measures. Wi-Fi is allowed, and setup refuses a link that is too slow. TODO(P-speed report): minimum link figures.
- The model comes from Hugging Face (a public 4-bit checkpoint), is verified by hash, and is converted on the box.

## Setup

Setup is both a `ragon-admin` command and a page in Admin. The command name and flags are TODO(I-cmd report).

1. Pair the two boxes, if they are not paired.
2. Start setup from either interface. It measures the link, downloads only this box's half of the model,
   verifies the hash and converts it. TODO(P-load report): conversion time (once); TODO(P-load report): load time.
3. Setup switches each box to text-only (no desktop) to free memory. Users are told before it happens, and the
   change is reversible.
4. The pair stays loaded. While it is loaded the two boxes serve the Advisor only; a command switches them back.

## Limits

- Text only. Images are a later release.
- One conversation at a time first. Context: TODO(P-speed report): context length supported at launch.
- Interactive wait: Ragon waits for a limited time, then continues alone. A skip key is shown while waiting.
  TODO(P-speed report): the wait limit as shipped (planned: a few minutes).
- Night Shift: a capped amount of advisor time per failed task. TODO(P-load report): the cap as shipped.
- Advice that is followed and still fails gets one more round; then Ragon stops and tells the user.
- When the pair is busy, the next asker waits with a shown position; interactive asks go before background ones.
- If the link drops, the answer fails cleanly, Ragon is never blocked, and the pair reconnects by itself.
- Speed: TODO(P-speed report): tokens per second as measured on our own pair. No figure is claimed before that
  report, and none is compared with a public result unless we ran the same test ourselves (D-claims).
- Preview label: nothing ships until the first speed bar is met.
