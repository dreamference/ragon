# Will it run on your machine?

Run one command before you install anything. It reads your chip, memory, graphics, operating system and free disk, and tells you in a few seconds whether the machine can run the model itself or should use Ragon as a client.

## Run the check

On macOS or Linux:

```sh
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/fit.sh | sh
```

On Windows, in PowerShell:

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/fit.ps1 | iex
```

Nothing needs to be installed first: no Python, no `jq`, no administrator rights. Downloading the script is the only network use. The check itself sends nothing anywhere, and it never reads your host name, your user name, serial numbers or network interfaces.

## What the answer means

The answer is one of three tiers, with the reason in one plain sentence.

| Tier | What it means |
| --- | --- |
| **Full node** | The machine runs the model with room for many conversations at once. |
| **Entry node** | The machine runs the model at the same per-conversation speed as the full machine of the same chip, with fewer conversations at once. |
| **Client only** | The machine cannot run a Ragon node today because of chip support, the operating system version or available memory. |

The tier comes from three facts, and the first that fails decides:

1. **Chip and operating system.** The chip family must have a supported engine, on a supported operating system version.
2. **Memory.** The nominal size is read honestly, including the part reserved for the graphics chip on machines that split it off. Sizes between the steps take the step below.
3. **Free disk.** Too little disk does not change the tier. The answer stays the same and tells you how much to free.

A fact the check cannot read is shown as unknown, and an unknown fact never raises the tier.

## What to expect

For a node tier, the check also prints the speed to expect on the same chip and memory: reading a long prompt, writing, the wait for the first word, and how many conversations fit at once. Every figure is marked **measured** or **estimated**, with the date of the measurement. A figure nobody has measured yet is shown as not measured yet; nothing is filled in by guess.

The [website fit table](https://ragon.dreamference.ai/#fit) lists the source for every row.

## The next step

- **Full or entry node:** the check prints the install command for a node. See [Installation](installation.md).
- **Client only:** Install the client and use a node on your network. See [Installation](installation.md#install-a-release) and [System requirements](system-requirements.md).

The installers run the same check as their first step. Asking for a node on a machine the check calls client only stops with the reason before anything is installed.
