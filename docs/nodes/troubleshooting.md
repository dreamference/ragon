# Troubleshooting nodes

Choose the situation that matches yours; each link goes to the section that answers it.

<div class="grid cards" markdown>

-   **[Apple silicon Mac: memory, Q4 default and image refusal](mac.md#troubleshooting)**

    ---

    The Mac node comes in 0.9.10.1, about a week after 0.9.10: full support on M5 Max and M5 Pro (64 GB+), Q4 projections and Neural Engine defaults, 32 GiB plain-words refusal, and HTTP 400 image refusal until 0.9.11.

-   **[Windows on AMD Ryzen AI Max: service, driver and memory](windows.md#troubleshooting)**

    ---

    The Windows node comes in 0.9.10.1, about a week after 0.9.10: `ragon-node` Windows service, Smart App Control, 32 GiB plain-words refusal, and HTTP 400 image refusal.

-   **[Linux on AMD Ryzen AI Max: setup and graphics memory](amd-linux.md#troubleshooting)**

    ---

    <strong class="new-0910">New in 0.9.10</strong> The kernel floor, the firmware memory setting, the groups, host-memory checks, and the "reboot needed" message.

-   **[A laptop does not find the DGX Spark](../get-started/installation.md#6-optional-your-laptop-as-a-client)**

    ---

    On Wi-Fi, power saving loses most of the network answers. `ragon-admin host check` warns about it.

-   **[A device does not reach the DGX Spark from away](remote.md#what-if-it-does-not-work)**

    ---

    Check the overlay, the relay box and the device's own connection.

-   **[A health check is not `ok`](monitoring.md#where-to-look-when-a-check-is-not-ok)**

    ---

    What each failing check of the node monitor means and what to look at.

-   **[The DGX Spark hangs](remote.md#how-do-i-restart-a-hung-gb10-from-a-distance)**

    ---

    Restart a hung node from a distance.

</div>

## Start with these checks

On the node:

```bash
ragon-admin host check       # host settings, Wi-Fi power saving, missing packages
ragon-admin status           # what is running
ragon-admin monitor status   # the node monitor's latest checks
```

On a client:

```bash
ragon node list              # the nodes it found, and which one it uses
ragon exec "say hi"          # does the model answer?
```

!!! note "32 GiB start refusal (<strong class=\"new-0910\">New in 0.9.10</strong>)"
    Starting `ragon-serve` on a Linux or Windows machine with 32 GiB of memory exits immediately with status `3` and one plain sentence naming the installed memory, the host reserve and what the 27B model needs. Use a 32 GiB machine as a client connected to a 64 GB+ node. A Mac below 36 GB is not refused: it starts one small session with a warning ([Apple silicon Mac](mac.md#a-mac-with-32-gib-starts-small-with-a-warning)).

For problems with the agent itself, see the terminal agent's [Troubleshooting](../terminal/troubleshooting.md).
