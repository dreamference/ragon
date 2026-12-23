# Troubleshooting nodes

Find your problem below and go straight to the fix.

Start with [the three checks](#start-with-these-checks), then pick your case.

<div class="grid cards" markdown>

-   **[Apple silicon Mac: memory, Q4 default and image refusal](mac.md#troubleshooting)**

    ---

    Small-memory warning, images, restarting the model server.

-   **[Windows on AMD Ryzen AI Max: service, driver and memory](windows.md#troubleshooting)**

    ---

    The Windows service, Smart App Control, memory and images.

-   **[Linux on AMD Ryzen AI Max: setup and graphics memory](amd-linux.md#troubleshooting)**

    ---

    The kernel floor, the firmware memory setting, the groups, host-memory checks, and the "reboot needed" message.

-   **[A laptop does not find the DGX Spark](../get-started/installation.md#6-optional-your-laptop-as-a-client)**

    ---

    On Wi-Fi, power saving loses most of the network answers. `ragon-admin host check` warns about it.

-   **[A device does not reach the DGX Spark from away](remote.md#what-if-it-does-not-work)**

    ---

    Check the overlay, the relay box and the device's own connection.

-   **[A node of a cluster gets no requests](manage-cluster.md#states)**

    ---

    What each state on Admin's Nodes page means, and what to do about it.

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

!!! note "The model server will not start on a 32 GiB machine"
    On Linux or Windows it exits with status `3` and says why. Use that machine as a client of a 64 GB+ node. A Mac below 36 GB starts, with a warning ([Apple silicon Mac](mac.md#a-mac-with-32-gib-starts-small-with-a-warning)).

For problems with the agent itself, see the terminal agent's [Troubleshooting](../terminal/troubleshooting.md).
