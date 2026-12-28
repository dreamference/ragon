<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# 在你自己的硬件上，比肩 Anthropic 和 OpenAI。

Ragon 既是编程智能体，也是聊天助手，可以在终端里使用，也可以在带独立窗口的应用里使用。它会读取和编辑你的项目，并运行测试。模型运行在一台由你控制的电脑上，这台电脑称为节点（node）。你可以直接在节点上工作，也可以从本地网络中的另一台电脑连接到它。

它面向的是这样的开发者：拥有或计划使用 DGX Spark、搭载 AMD Ryzen AI Max+ 395 的 PC 或 Apple silicon 电脑，并且不想把自己的代码发送到云端。

[**安装**](#install) | [**在 GitHub 上给 Ragon 加星**](https://github.com/dreamference/ragon)

## 为什么选 Ragon

- **无需云账户。** 你登录的是自己的节点。不按 token 收费，也没有使用情况遥测。[隐私详情](https://ragon.dreamference.ai/docs/reference/privacy/)。
- **网页搜索是可选的。** 当你或智能体请求搜索时，查询会发送到搜索引擎，其中可能包含你项目里的文本。
- **阻断智能体命令的网络访问。** 在 Linux 上，输入 `/airgapped on`。在 macOS 上，则在终端里运行 `ragon airgapped default on`，然后重启 Ragon。
- **检查网络连接。** 在装有 `strace` 的 Linux 节点上，`ragon-admin audit egress` 会显示一次测试会话连接过哪些网络目标。
- **开源，权重免费。** Ragon 采用 AGPL v3 许可证。它的默认模型是 Qwen3.8-27B，权重可以免费下载。

<a name="install"></a>
## 安装

要运行模型，请在下面选择你的节点。已经有节点了？直接跳到客户端的命令。节点请预留 44 GB 的可用磁盘空间；Linux 或 macOS 节点会下载约 20 GB 的模型权重。

设置节点需要管理员权限。你可以先[阅读 Linux 和 macOS 安装脚本](https://github.com/dreamference/ragon/releases/latest/download/install.sh)。

### 节点：DGX Spark 或兼容的 128 GB 系统

在 DGX Spark 上，请使用 DGX OS 7，或使用受支持的 Ubuntu 24.04 并安装 Docker 和 NVIDIA Container Toolkit。如果是运行 Ubuntu 24.04 的 128 GB AMD Ryzen AI Max+ 395 电脑，请先按照 [AMD 设置指南](https://ragon.dreamference.ai/docs/nodes/amd-linux/)预留显存并检查内核和 Docker Engine，然后再运行同一条命令。

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

当安装程序报告服务器已启动时，在你的项目目录中打开终端并运行 `ragon`：

```bash
cd your-project && ragon
```

如果这台机器不符合节点要求，安装程序可以只安装客户端，所以请阅读它输出的摘要。

### 节点：搭载 M5 或更新芯片的 Apple silicon 电脑

需要 macOS 27.2 或更高版本，以及 Apple Command Line Tools（`xcode-select --install`）。在 `--role node` 后加上 `--dry-run` 可以预览要执行的步骤。

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### 节点：配备 AMD Ryzen AI Max+ 395 的 Windows 11 电脑（64 GB 或更多）

未签名的预览版：必须关闭智能应用控制（Smart App Control）。请在以管理员身份打开的 PowerShell 中运行。新建的 Windows 节点会从一台 Linux Ragon 节点获取模型权重（[Windows 节点指南](https://ragon.dreamference.ai/docs/nodes/windows/)）。

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### 客户端：Linux 或 macOS

Linux（x86-64 或 Arm64），或 macOS 12 或更高版本：

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### 客户端：Windows 11

未签名的预览版：必须关闭智能应用控制（Smart App Control）。

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

详情请参阅[你的机器需要满足的条件](https://ragon.dreamference.ai/docs/get-started/system-requirements/)和[安装指南](https://ragon.dreamference.ai/docs/get-started/installation/)。

## 实测速度

| 机器 | 生成速度 | 提示词处理速度（32K token 提示词） | 实测日期 | 方法 |
|---|---|---|---|---|
| NVIDIA DGX Spark，128 GB | 68.2 tok/s | 约 2190 tok/s | 2026-11-21 | [方法](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max，128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [方法](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro，64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [方法](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| AMD Ryzen AI Max+ 395 上的 Windows 11，128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [方法](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| AMD Ryzen AI Max+ 395 上的 Linux，128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [方法](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

生成速度以每秒生成的 token 数衡量。提示词处理速度反映模型处理提示词的快慢。每个“方法”链接都描述了对应机器的工作负载。

## 你能用它做什么

- **终端智能体。** 它会在你设定的沙箱和审批设置下编辑文件、运行命令和测试。模型支持最长 262,144 token 的上下文；每个会话实际能用多少，取决于你节点的配置。
- **Night Shift。** 在 Linux 节点上启用它，然后用 `/night add` 把任务加入队列。每个本地任务都会留下一个分支，供你审阅和合并。
- **聊天与图片。** 在 [2026-11-30 的测试](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md)中，一台 128 GB 的 DGX Spark 同时承载了十个对话。DGX Spark 支持向模型输入图片；AMD 和 Apple silicon 节点则接受文本和代码。
- **你的技能。** Ragon 会读取 Claude Code、Gemini CLI、OpenClaw 和 Hermes 中符合条件的 `SKILL.md` 指令。`ragon skill list` 会显示哪些技能可用。

## 在 GitHub 上给 Ragon 加星

想等硬件准备好了还能找到 Ragon？打开 [dreamference/ragon](https://github.com/dreamference/ragon)，点击 **Star**。

[Ragon 不发送任何数据](https://ragon.dreamference.ai/zh/privacy/)

---

NVIDIA、DGX 和 DGX Spark 是 NVIDIA Corporation 的商标。AMD 和 Ryzen 是 Advanced Micro Devices, Inc. 的商标。Apple、Mac 和 macOS 是 Apple Inc. 的商标。Windows 是 Microsoft Corporation 的商标。Ragon 与上述公司均无隶属关系，也未获得其中任何一家公司的背书。
