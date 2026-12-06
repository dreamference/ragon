# Nodes

A **node** is a machine that serves Ragon's model: your DGX Spark or your Apple silicon Mac. Every other computer that uses it is a **client**.

A client finds its node by itself on your network. You can also name one with `RAGON_NODE=<host>` or `ragon node use <name>`, and `ragon node list` shows what it found.

- **[Connect from another computer](connect.md)**: a laptop, a second DGX Spark, or a node set up from far away.
- **[Accounts](accounts.md)**: every node asks you to sign in; one node, the primary, keeps the accounts.
- **[Away from home](remote.md)**: reach the DGX Spark from anywhere without opening a port on your router.
- **[Monitoring](monitoring.md)**: the node watches its own model server, memory, disk, GPU and services.
- **[Mac node](mac.md)**: Apple silicon (M5 Max and M5 Pro), what it needs and its measured speeds against Splash.
- **[Linux on AMD Ryzen AI Max](amd-linux.md)**: setup, kernel and firmware memory setting, and troubleshooting for the AMD node (coming in 0.9.10).
- **[Troubleshooting](troubleshooting.md)**: where to look when something does not work.
