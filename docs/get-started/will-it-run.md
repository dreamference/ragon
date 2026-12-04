# Will it run on your machine?

The fit check reads your chip, memory, graphics, operating system and free disk before you install Ragon. It tells you in a few seconds whether the machine can run the model itself or should use Ragon as a client.

## Run the check

Look for the fit script for your operating system in the assets for your [Ragon release](https://github.com/dreamference/ragon/releases). If it is available, download it and run the matching command from your download directory.

On macOS or Linux:

```sh
sh ./fit.sh
```

On Windows, in PowerShell:

```powershell
.\fit.ps1
```

If your release has no fit script for your operating system, use the [system requirements](system-requirements.md) to check your machine.

Nothing needs to be installed first: no Python, no `jq`, no administrator rights. Downloading the script is the only network use. The check itself sends nothing anywhere, and it never reads your host name, your user name, serial numbers or network interfaces.

## What the answer means

The answer is one of three tiers, with the reason in one plain sentence.

| Tier | What it means |
| --- | --- |
| **Full node** | The machine runs the model with room for many conversations at once. |
| **Entry node** | The machine runs the model at the same per-conversation speed as the full machine of the same chip, with fewer conversations at once. |
| **Client only** | The machine cannot run a Ragon node today because of chip support, the operating system version or available memory. |

The check determines your tier from chip and operating system support, then memory.

1. **Chip and operating system.** The chip family must have a supported engine, on a supported operating system version.
2. **Memory.** The nominal size is read honestly, including the part reserved for the graphics chip on machines that split it off. Sizes between the steps take the step below.

The check reports free disk separately. If a node is short on space, it keeps its tier and the check tells you how much space to free before installing.

A fact the check cannot read is shown as unknown, and an unknown fact never raises the tier.

## What to expect

For a node tier, the check also prints the speed to expect on the same chip and memory: reading a long prompt, writing, the wait for the first word, and how many conversations fit at once. Every figure is marked **measured** or **estimated**, with the date of the measurement. A figure nobody has measured yet is shown as not measured yet; nothing is filled in by guess.

The [website fit table](https://ragon.dreamference.ai/#fit) shows each listed chip family and memory size with its tier, any measured or estimated figures, and the source date.

## The next step

- **Full or entry node:** the fit check gives node installation guidance. Follow the [installation instructions](installation.md) for your release once you have enough free disk.
- **Client only:** Install the client and use a node on your network. See [Installation](installation.md#install-a-release) and [System requirements](system-requirements.md).

Use the fit check or the system requirements before requesting a node installation. Installer support for automatic fit checks depends on your release.
