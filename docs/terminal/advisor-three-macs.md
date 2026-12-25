# Advisor on three Macs (preview)

!!! warning "This release cannot set it up yet"
    Setup needs an engine program for the Mac, `ragon-mac-stage`, and releases do not include it yet. A Mac's own node program also does not answer the requests that the three machines send each other. Until a release has both, setup says what is missing and changes nothing.

The [advisor](advisor.md) is a second, larger model that a session can ask for advice when a task is stuck. This preview spreads such a model over three Macs that you paired, for example three Mac minis. Each Mac holds one part of the model, called a stage. A question goes through all three stages, one after the other, so all three must be there for an answer.

It is off unless you switch it on. While it is off, `ragon-admin advisor setup` does not know the three machines, nothing is started or downloaded, and no machine is asked.

## What it will need

- Three Macs, [paired with each other](../nodes/connect.md). The stages talk to each other over an encrypted link that uses the keys of the pairing.
- The switch in `~/.config/dreamference/config.toml` on each of the three:

```toml
[features]
advisor_mac_chain = true
```

- Room for the model files. Each Mac keeps only the files that its own stage reads, so the three do not need the same space. Setup names the size and refuses before the download when the disk has no room.
- Memory: measured later, on three real machines.

A fourth Mac, or any other node, is not part of it. If you run the setup there, it says that the machine stays an ordinary node, and changes nothing.

## Set it up

Run the same line on each of the three machines, with the three names in the same order:

```bash
ragon-admin advisor setup --machines mini-1 mini-2 mini-3
```

Start with the last machine and end with the first, because each stage connects to the one after it. Setup finds out by itself which of the three it runs on and says which machine is next. The first machine is the one that answers questions, so work there when you want advice. Its setup says “Advisor is set up” only when all three answer; otherwise it names the machine that does not.

A machine that already has half of the [two-node advisor](advisor.md) must remove that first.

## See whether it works

`ragon-admin advisor status` on any of the three names each stage and its machine:

```text
stage 0 mini-1 (this machine): answering
stage 1 mini-2: answering
stage 2 mini-3: not answering
```

“Set up differently” means that the machine has another program, other model files or another order of the names. Run the setup there again.

## When a machine is lost

The advisor needs all three machines. If one is switched off or leaves the network, your session goes on without advice and says so:

> The advisor did not answer, so this session goes on without advice.

Your work is not held up beyond the time a question may take, and nothing in it depends on the advisor. When the machine is back, run the setup on it again. Then run it again on the machines before it, up to the first.

`Alt+S` skips a question in the terminal, as with every advisor. A question that you skip yourself is not reported.

## Remove it

Run `ragon-admin advisor remove` on each machine. With `--purge` it also deletes the model files. Removing the pairing with one of the three ends the setup on the machine where you remove it, too. If you only switch the feature off, no session asks the advisor any more, but the stages keep their memory until you remove them.

## What is not known yet

- Speed: measured later. There is no figure for it, and none is promised.
- Memory for each stage: measured later.
- Whether the answers equal those of one large machine: a check of 120 recorded answers decides that before this leaves the preview.
