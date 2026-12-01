# Nodes

A **node** is a machine that serves Ragon's model: your DGX Spark. Every other computer that uses it is a **client**.

A client finds its node by itself on your network. You can also name one with `RAGON_NODE=<host>` or `ragon node use <name>`, and `ragon node list` shows what it found.

- **[Connect from another computer](connect.md)**: a laptop, a second DGX Spark, or a node set up from far away.
- **[Accounts](accounts.md)**: every node asks you to sign in; one node, the primary, keeps the accounts.
- **[Away from home](remote.md)**: reach the DGX Spark from anywhere without opening a port on your router.
- **[Monitoring](monitoring.md)**: the node watches its own model server, memory, disk, GPU and services.
- **[Troubleshooting](troubleshooting.md)**: where to look when something does not work.
