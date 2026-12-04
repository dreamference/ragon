# Troubleshooting nodes

Choose the situation that matches yours; each link goes to the section that answers it.

<div class="grid cards" markdown>

-   **[Linux on AMD Ryzen AI Max: setup and graphics memory](amd-linux.md#troubleshooting)**

    ---

    The kernel floor, the firmware memory setting, the groups, and the "reboot needed" message.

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

For problems with the agent itself, see the terminal agent's [Troubleshooting](../terminal/troubleshooting.md).
