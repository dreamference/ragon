## Ragon 0.9.10.1

**Ragon 0.9.10.1 新增两个节点：一台搭载 AMD Ryzen AI Max 的 Windows 11 PC，以及一台 Apple silicon Mac（M5 Max、M5 Pro）。** 两者提供与其他节点相同的模型，你网络中的客户端会自动发现它们。引擎与 0.9.10 相同，没有变化。

### 你将获得什么

- **Windows 节点：** `install.ps1 -Role node` 将节点安装为 Windows 服务，随 PC 启动，无需任何人登录。客户端在专用网络上发现它、与它配对、在其上运行作业，并向它提交夜间任务（Night Shift）；DGX Spark 节点可以把自己的模型复制给它（`sync-model`，中断后按哈希续传）。当 PC 内存不足时，该服务会停止引擎，内存恢复后再重新启动它。
- **Apple silicon Mac 节点：** 在 `macOS 27.2` 或更高版本上，`install.sh --role node` 将节点安装为系统服务，随 Mac 启动，无需任何人登录，并在端口 `8000` 上向你的本地网络提供模型。
- **从每个客户端配对和使用夜间任务（Night Shift）：** Linux、macOS 和 Windows 客户端只用 `ragon` 即可与节点配对并向它提交夜间任务，无需 `ragon-admin`。

### 更新前后

1. **更新：** 使用 `ragon update` 更新客户端或 Windows 节点，或重新运行发布安装程序（`install.sh`、`install.ps1`）。
2. **Mac 节点：** 再次运行 `install.sh --role node` 来更新它；在 Mac 上运行 `ragon update` 只会更新你自己的客户端。

### 已知问题

- **Windows 节点暂无网页搜索、语音、图片搜索和 forge：** 该节点提供模型、作业和夜间任务；这四项将在 0.9.11 中推出。客户端自身的网页搜索仍可正常使用。
- **Mac 节点：仅提供模型服务。** 它不运行作业，不接受配对、模型复制或夜间任务，也尚无网页搜索、语音、图片搜索、forge 或网络审计。请仅在可信网络中使用：与 0.9.10 的 Mac 引擎一样，它不会在端口 `8000` 上检查登录或 API 密钥。
- **Windows 空闲内存（W2）** 自 0.9.10 起未变：在 32K 上下文下空闲的引擎比目标多占用 1.1–1.5 GiB。
