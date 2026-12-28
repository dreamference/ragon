# Will it run on your machine?

<p>The offline fit check (`fit.sh` and `fit.ps1`) ships as a release asset.</p>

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
| **Full node** | The machine runs the model (128 GB tier) with room for several conversations at once. |
| **Entry node** | The machine runs the model (64 GB tier) at the same per-conversation speed as the full machine of the same chip, with fewer conversations at once. |
| **Client only** | The machine can connect to a node. This includes 64 GB AMD Ryzen AI Max machines running Linux in Ragon 0.9.12. It also applies when the machine is below the 64 GB entry-node tier (48 GB on a Mac with an M3 or later chip; M3 and M4 are untested) or lacks a supported chip or operating system version (including 32 GiB machines; see item 3 below for Apple M5 Macs below 48 GB). |

The check determines your tier from chip and operating system support, then memory.

1. **Chip and operating system.** The chip family must have a supported engine (NVIDIA DGX Spark on Linux, any **Apple M5** family chip — measured on M5 Max and M5 Pro at 64 GB+ — on macOS 27.2 or newer, or AMD Ryzen AI Max+ 395 on Windows 11 or Ubuntu 24.04), on a supported operating system version. A Mac node needs M3 or later: M3 and M4 with at least 48 GB are accepted as an **untested chip**, on the engine's slower fallback: the fit check says so, and the installer asks you to confirm it. Below 48 GB they report **Client only**. M1 and M2 are **Client only** at any memory size: the engine does not start on them, and `install.sh --role node` refuses them.
2. **Memory.** The nominal size is read honestly, including the part reserved for the graphics chip on machines that split it off. Sizes between the steps take the step below. A 48 GB Mac with an M3 or later chip (M3 and M4 are untested) is an **Entry node** with a warning: the model fits, but there is little room for a long conversation. On Linux on AMD Ryzen AI Max, a 64 GB machine is **Client only**, because it cannot reserve the 60 GB of graphics memory the model server needs; on a larger machine a firmware graphics carve-out below 60 GB (`Auto` gives 0.5 to 4 GB) triggers a warning naming the BIOS setting to raise.
3. **32 GiB machines and Macs below 48 GB.** Any machine below 64 GB (including 32 GiB), except a 48 GB Mac with an M3 or later chip (M3 and M4 are untested), is reported by `fit.sh` and `fit.ps1` as **Client only** for the default 27B model. On Linux and Windows, starting `ragon-serve` directly on a 32 GiB host exits (code 3) with a plain-words message stating the installed memory, the host reserve and the GiB needed. From 32 GB to below 48 GB, an Apple M5 Mac can still be installed as a node by hand, for one short conversation at a time: when nothing else refuses the Mac, the fit check says so, and `install.sh --role node` says that the fit check counts the Mac as client only. Below 32 GB neither says so. On an Apple M5 Mac below 36 GB, `install.sh --role node` and `ragon server` start with a clear small-memory warning (expect one short conversation at a time, and requests refused while other apps use memory) rather than refusing, unless macOS does not report a memory size or even one short session cannot fit in available memory ([Apple silicon Mac](../nodes/mac.md)).

The check reports free disk separately. If a node is short on space, it keeps its tier and the check tells you how much space to free before installing.

A fact the check cannot read is shown as unknown, and an unknown fact never raises the tier.

## What to expect

For a node tier, the check also prints the speed to expect on the same chip and memory: reading a long prompt, writing, the wait for the first word, and how many conversations fit at once. Every figure is marked **measured** or **estimated**, with the date of the measurement. A figure nobody has measured yet is shown as not measured yet; nothing is filled in by guess.

The [website fit table](https://ragon.dreamference.ai/#fit) shows each listed chip family and memory size with its tier, any measured or estimated figures, and the source date.

## The next step

- **Full or entry node:** the fit check gives node installation guidance. Follow the [installation instructions](installation.md) once you have enough free disk. `--role node` (`install.sh`) runs the verified fit check first and stops cleanly on Linux before changing the machine if the check reports client only (without `--role`, the installer goes on and installs the client); the Windows node is `install.ps1 -Role node` (on macOS, `install.sh --role node` needs macOS 27.2 or newer and an Apple M5 or later at full speed, or an M3 or M4 chip with at least 48 GB as an untested chip, which you confirm; on an M5 from 32 GB to below 48 GB, when nothing else refuses the Mac, it says that the fit check counts the Mac as client only, below 36 GB it also prints the small-memory warning, and it goes on).
- **Client only:** Install the client and use a node on your network. See [Installation](installation.md#install-a-release) and [System requirements](system-requirements.md).

Use the fit check or the system requirements before requesting a node installation. The installer runs an automatic fit check as its first step.
