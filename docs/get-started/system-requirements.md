# System requirements

You can run the AI model on a supported machine or use Ragon as a client that connects to another
machine running the model. The machine that runs the model is called a node.

## Run the model today

Ragon runs the model on **DGX Spark and compatible machines with 128 GB of unified memory**.
Compatible machines use the same NVIDIA chip and ship with DGX OS 7, based on Ubuntu version 24.04.
They include the Acer Veriton GN100, ASUS Ascent GX10, Dell Pro Max with NVIDIA Grace Blackwell,
Gigabyte AI TOP ATOM, HP ZGX Nano, Lenovo ThinkStation PGX and MSI EdgeXpert.

See [how to install a node](installation.md#install-node).

## Run the model on more machines

| Platform | Hardware |
| --- | --- |
| macOS | Apple silicon (M5 Max, M5 Pro) in a Mac mini, Mac Studio or MacBook Pro: [Mac node](../nodes/mac.md) |

**Coming in 0.9.10**

| Platform | Hardware |
| --- | --- |
| Windows 11 | AMD Ryzen AI Max |
| Linux | AMD Ryzen AI Max |

Mac and Linux nodes support **64 GB or more of unified or shared memory**. The full tier needs
**128 GB**. Support for **32 GB** is coming later.

The Linux AMD node has its own setup guide, including the firmware memory setting it needs: [Linux on AMD Ryzen AI Max](../nodes/amd-linux.md).

## Connect to a node as a client

The client runs on **Linux**, **macOS** and **Windows 11**. The Windows client is in preview. There is
no model memory requirement for the client because the node runs the model. See [installation instructions for your platform](installation.md#install-a-release).

## Check how much memory you have

- **macOS** — Choose **About This Mac** from the Apple menu and look for **Memory**.
- **Windows** — Open **Task Manager**, choose **Performance**, then **Memory**.
- **Linux** — Run `free -g` and read the `total` column on the `Mem:` row. On an AMD Ryzen AI Max machine,
`free -g` leaves out the memory reserved for the GPU: see [Linux on AMD Ryzen AI Max](../nodes/amd-linux.md#check-the-memory).

## Use a machine with less memory

Use Ragon as a client and [connect to a node on another machine](../nodes/connect.md).
