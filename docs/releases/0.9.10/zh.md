## Ragon 0.9.10

Ragon 0.9.10 将本地模型服务带到 **NVIDIA DGX Spark**（以及兼容的 128 GB 机器）和 **AMD Ryzen AI Max 上的 Linux**。**Apple silicon Mac 节点**（M5 Max 和 M5 Pro）以及 **AMD Ryzen AI Max 上的 Windows 11 节点** 随 **0.9.10.1** 发布，距 0.9.10 约一周；macOS 和 Windows 客户端、桌面应用以及 Windows 引擎包随 0.9.10 发布。另外新增：`ragon-serve` 中的分页 KV 与写时复制分叉、`ragon web` 和桌面应用中的 **管理员模式**、**VS Code 扩展**、**定时自动化**，以及离线的 **桌面工作**。

### 你将获得什么

- **节点平台与安装前适配检查。** Ubuntu 24.04 LTS x86-64（`install.sh --role node`，`ragon-serve-hip` 容器）在搭载 Radeon 8060S 显卡（`gfx1151`）且内存为 64 GB 或 128 GB 的 AMD Ryzen AI Max+ 395 处理器上提供模型服务。同一处理器上的 Windows 11 x64 节点（`install.ps1 -Role node`，原生 HIP `ragon-serve.exe`，运行于 `ragon-node` 服务下）随 0.9.10.1 发布，距 0.9.10 约一周；0.9.10 已附带 Windows 引擎包（`ragon-serve.exe`）和 Windows 客户端。在下载任何内容之前，`fit.sh` 和 `fit.ps1` 会离线检查机器并给出明确结论。内存为 **32 GiB** 的主机在服务器启动时会被拒绝，返回状态 `3` 以及一句说明，指出已安装内存、主机保留量和 27B 模型所需内存。
- **Apple silicon Mac 节点：随 0.9.10.1 发布。** Mac 节点随 0.9.10.1 发布，距 0.9.10 约一周；0.9.10 提供 macOS 客户端和桌面应用。在 Apple silicon Mac（M5 Max 或 M5 Pro，64 GB 入门档或 128 GB 完整档）上，`ragon-serve` 在 Metal 上提供模型服务，默认使用 4 位量化投影（`Q4`）和神经网络引擎（`RAGON_METAL_PROJ=fp8` 和 `RAGON_METAL_ANE=0` 可分别关闭它们）。Mac 节点在端口 8000 上向本地网络提供模型服务，并通过 Bonjour 在本地网络中宣告自己，因此其他电脑上的 `ragon` 可以找到它；参见关于可信网络的已知问题条目。任务、配对、模型同步、夜间任务、搜索、语音和 forge 将在之后的版本中提供给 Mac 节点。
- **`ragon-serve` 中更快的上下文共享与有界内存。** `ragon-serve` 默认使用分页 KV 缓存（在默认配置下最多支持 262,144 个 token，每个会话 196,608 个），使用按 LoRA 适配器或显式 `X-Ragon-Share-Scope` 请求头划分范围的全局内容寻址前缀存储，并提供写时复制的真分叉，使并行分支共享提示页而无需重新预填充。0.9.10 中 `--auto-prefix` 默认关闭，因此独立会话除非明确要求，否则绝不共享前缀页。在 Windows HIP 上，单会话启动（`--sessions 1`）会省略未使用的侧向预填充暂存区（在 Windows W2 检查中节省 `1.2 GB` 空闲内存）。结构化 JSON 模式输出可在 DGX Spark 以及 Windows 和 Linux HIP 服务器上使用；在 Apple silicon Metal 上，0.9.10 中 Mac 的结构化输出默认关闭（启用时速度不变）。图像输入可在 DGX Spark 上使用；在 0.9.10 中，Mac、AMD 上的 Windows 和 AMD 上的 Linux 节点会以 HTTP 400 错误干净地拒绝图像请求（`"images are not supported on the Metal backend"` / `"images are not supported on the HIP backend"`），Mac 图像输入将在 0.9.11 发布。
- **`ragon web` 和桌面应用中的管理员模式（`Ask / Work / Admin`）。** 拥有 `admin` 角色的账户会在顶部栏获得第三个切换开关，其后是主节点上的实时角色检查、类型化策略门控、针对破坏性或远程高风险操作的分步密码确认，以及持久的排队任务。页面包括舰队仪表板（健康卡片、历史图表和节点标签）、节点与放置、账户与 `--admin` 审计日志、模型服务器控制、**辅助进程与断网开关**（Sidecars and the Air-gap switch）、**密钥与 TLS 证书清单**（只读的证书指纹、SAN 和 UTC 到期时间，以及 API 密钥元数据和吊销；0.9.10 版本不提供证书续期和吊销）、**主机检查与已清理的支持包**、各节点的 Forgejo 卡片、夜间任务、能源与电源、存储与备份、实验室，以及开发者诊断。
- **VS Code 扩展、定时自动化、桌面工作与受控浏览器。** `ragon ide install` 将随附的 `dreamference.ragon` 扩展安装到 VS Code 1.96+ 或兼容的编辑器中。`ragon automations` 使用 RFC 5545 `RRULE` 规则在一个收件箱下安排周期性智能体任务（`Night Shift` 以 `night` 类型运行，可用 `ragon-admin night migrate` 迁移）。`ragon desk` 增加离线的 Word（`.docx`）、Excel（`.xlsx`）、PowerPoint（`.pptx`）和 PDF 创建与编辑功能，提供视觉页面检查（`ragon desk check`）和快照撤销（`ragon desk undo`），并在打开非代码文件夹时提供通俗易懂的工作视图。`ragon browser` 增加由模型调度的无头浏览器，具有按来源审批和严格的环回/RFC1918 屏蔽。在 Linux 上，`amd64` 桌面 `.deb` 现在可与 `arm64` 并存安装。
- **`ragon desk undo` 在 Windows 上还不能使用。** 在 Windows 上，Ragon 修改文件之前不会保存快照，因此请先自行备份重要文件。
- **舰队监控与信使通知。** 节点监视器新增舰队配置（`ragon-admin monitor`）、历史查询（`ragon-admin monitor history`）、电源与意外重启检测、模型端口可达性检查、仪表板历史图表，以及向管理员信使桥接发送的自动舰队健康通知。

### 实测质量

**SWE-bench Verified，83 个任务**（最终夜间运行 `rel10-final-night-1211`，2026 年 12 月 11–12 日，DGX Spark 上的 `ragon-serve` `200e6577`；这 83 个任务在该夜的四个分组中均已评分）：

| Ragon 0.9.10 配置 | 解决数 | 比率 |
| --- | --- | --- |
| 三次尝试，自动选择（chooser v1） | 68.5 / 83 | 82.5 % |
| 单次尝试 | 60 / 83 | 72.3 % |
| Ragon 0.9.9，单次尝试，相同的 83 个任务 | 56 / 83 | 67.5 % |
| 三次尝试中的最佳者（oracle） | 70 / 83 | 84.3 % |

单次尝试的对比基于相同的 83 个任务进行配对：0.9.10 相对 0.9.9 没有表现出退步（McNemar p = 0.503），该差异也不作为改进来宣称。在计划的 100 个任务中，有 83 个在四个分组中都已评分：未评分的 17 个是三台机器排序列表的字母末尾部分（9、5 和 3 个任务；五项中的一项运行了但未评分），由该夜的开始截止时间切掉，而非按结果挑选。将每台机器的切片按其完整的 20 个任务、以该机器自身的比率重新加权，得到三次尝试约 80.9 % 的估计值，以及单次尝试相对 0.9.9 的 68.9 % 对 66.2 %；若那 17 个任务全部失败或全部通过，三次尝试的得分将分别为 68.5 % 或 85.5 %。这些数字是在项目自有机器上比较 Ragon 配置的结果，并非排行榜分数。

**SimpleQA Verified，1,000 个问题：**

| 设置 | F1 | 已评分 |
| --- | --- | --- |
| 启用网络搜索（`ragon-search`、`ragon-fetch`） | 90.1 | 991 / 1,000 |
| 断网（无网络搜索；最接近基准公布的无工具设置） | 17.8 | 1,000 |

**其他系统的公开分数**（由其作者公布，测试框架和硬件不同，不能逐次运行地直接比较）：此处未列出。基础模型 `Qwen/Qwen3.8-27B` 的模型卡（Hugging Face，2026 年 12 月 13 日查阅）未公布 SWE-bench Verified 或 SimpleQA Verified 分数，因此此处不列出任何未经阅读来源确认的分数。

### 平台可用性与实测速度

下方的速度和内存数据按平台标注日期（Apple silicon Mac 为 **2026 年 12 月 10 日**，构建版本 `dfa377f5`；DGX Spark 和 AMD HIP 为 **2026 年 12 月 6 日**，并加上各平台签收测试的稳定性和内存数据）：

| 平台 | 内存档位 | 0.9.10 中的能力 | 实测亮点 |
| --- | --- | --- | --- |
| **NVIDIA DGX Spark 及兼容机器** | 128 GB 统一内存 | 文本、结构化 JSON 输出、图像输入、LoRA 适配器 | 在上述 SWE-bench 夜间运行后，于 2026 年 12 月 12 日在 `ragon-serve` `200e6577` 上签收；真分叉 `10K x 8` 首个 token `0.630 s`（12 月 6 日；SGLang 上为 `0.606 s`） |
| **Apple silicon Mac**（M5 Max、M5 Pro） | 64 GB 入门 · 128 GB 完整 | 节点随 0.9.10.1 发布（距 0.9.10 约一周）；0.9.10 提供客户端。模型服务如上文 Apple silicon Mac 节点段落所述（暂无任务、配对、模型同步、夜间任务、辅助进程或 forge）；Metal `ragon-serve`，Q4 投影和神经网络引擎默认开启；64 GB 入门档和 128 GB 服务压力门槛已通过（`dfa377f5`）；在 M5 Pro 64 GB 上完成 8 小时稳定性测试并通过（1,466 个请求，0 个失败，无内存增长）；128 GB 的 M5 Max 服务了四个 262,144 token 会话，并在约 45 秒内自行重启；仅支持 M5 Pro 和 M5 Max（旧款 Mac 会被拒绝）；0.9.10 中结构化 JSON 输出默认关闭（启用时速度不变）；HTTP 400 图像拒绝（图像输入在 0.9.11 提供） | **M5 Max**（`dfa377f5`，4 个会话，开启拆分）：`20.4 s` 加载，`1027 tok/s` 2K 读取（`2 s` 首个 token），`1064 tok/s` 32K 读取（`30.4 s` 首个 token；`0.122 s` 第二轮），`813 tok/s` 100K 读取（`123 s` 首个 token；`0.12 s` 第二轮），`131 tok/s` 短写入，`116 tok/s` 四路流写入（`0.407 s` 首个 token）。**M5 Pro**（64 GB 默认，`dfa377f5`，2 个会话，关闭拆分；`†` `f797cfb5`）：`489.2 tok/s` 2K 读取（`4.209 s` 首个 token），`451.7 tok/s` 32K 读取（`71.65 s` 首个 token；`0.183 s`† 第二轮），`340 tok/s` 100K 读取（`294.1 s` 首个 token；`0.231 s`† 第二轮），`71.15 tok/s` 短写入，`63.72 tok/s`† 四路流写入（`0.78 s`† 首个 token） |
| **Windows 11，AMD Ryzen AI Max+ 395** | 64 GB 入门 · 128 GB 完整 | 节点随 0.9.10.1 发布（距 0.9.10 约一周）；0.9.10 提供客户端和引擎包。`ragon-node` 下的原生 HIP `ragon-serve.exe`；文本和结构化输出；HTTP 400 图像拒绝；出货版本的 8 小时稳定性测试已通过（1,572 个请求，0 个失败）；网络审计已通过 | 模型加载 `6.00 s`；32K 下空闲内存 `24.68 GiB`，目标为 `23.17 GiB`（**高于目标，见已知问题**）；最大上下文下空闲 `38.88 GiB`，目标为 `38.51 GiB`；32K 和 100K 请求后的内存均在目标范围内 |
| **AMD Ryzen AI Max+ 395 上的 Linux**（Ubuntu 24.04 LTS） | 64 GB 入门（36–40 GB 预留显存） · 128 GB 完整（64 GB 预留显存） | `ragon-serve-hip` 容器；文本和结构化输出（稳定性测试中 16 个结构化请求全部通过）；HTTP 400 图像拒绝；8 小时稳定性测试已通过（1,453 个请求，0 个失败） | 热加载 `1.95 s`；32K 下空闲 `24.1 GiB`；单流编码解码 `45.8 tok/s` |

### 更新前后

1. **更新：** 使用 `ragon update` 更新现有安装，或重新运行发布安装程序（`install.sh`、`install.ps1`）。
2. **AMD Ryzen AI Max 上的 Linux 节点：** 在运行 `install.sh --role node` 之前，将固件中的显卡内存预留（`UMA Frame Buffer Size` / `Variable Graphics Memory`）设置为：128 GB 机器上为 **64 GB**，64 GB 机器上为 **36 至 40 GB**（切勿使用 `Auto`）；确保内核版本为 `6.18.4+`、Ubuntu HWE `6.17.0-19+` 或 OEM `6.14.0-1018+`，并将你的用户加入 `video` 和 `render` 组。
3. **夜间任务计划：** 现有的夜间任务仍可继续运行；准备就绪后，运行 `ragon-admin night migrate`，将旧的夜间任务条目迁移到 `ragon automations` 中作为 `night` 类型的规则。
4. **管理员模式访问：** `ragon web` 和桌面应用中的 **Admin** 开关仅对主节点上拥有 `admin` 角色的账户显示（`ragon-admin node user list` 可显示角色）。

### 已知问题

- **Windows 空闲内存高于目标（W2）：** 在搭载 AMD Ryzen AI Max+ 395 的 Windows 11 上，32K 上下文下空闲的 `ragon-serve.exe` 比 0.9.10 目标多占用 1.1 至 1.5 GiB 内存：参考机器上为 `24.68 GiB` 对 `23.17 GiB`（`+1.51 GiB`），另外两台机器上为 `26.4` 对 `25.3 GiB` 以及 `26.51` 对 `25.40 GiB`（`+1.1 GiB`）；在最大上下文下差距为 `+0.37 GiB`。32K 和 100K 请求后的内存在目标范围内，8 小时稳定性测试未显示增长（每小时 0.075 %）。0.9.10 中的 Windows 引擎包带着这一例外发布；Windows 节点随 0.9.10.1 提供。
- **Mac、AMD 上的 Windows 和 AMD 上的 Linux 的图像输入：** 在 0.9.10 中，Metal 和 HIP 节点提供文本请求服务（HIP 还提供结构化 JSON；0.9.10 中 Metal 上结构化 JSON 输出默认关闭），并以 HTTP 400 错误拒绝图像附件。Apple silicon 的图像输入将在 0.9.11 发布。
- **Apple silicon 速度与 Splash 对比：** 在 M5 Max 和 M5 Pro 上，模型加载、贪婪提示读取、单流短写入、四路流总写入以及空闲内存目前比 Splash 1.7.4 慢（而第二轮首个 token 延迟以及四路 4K 流的首个 token 更快）；所有实测数据和损失百分比都发布在文档速度表中（`docs/nodes/mac.md` 和 `docs/speed-mac.json`）。
- **未签名的 macOS 和 Windows 桌面安装包：** 0.9.10 中 macOS `.dmg` 和 Windows 11 安装程序仍未签名（macOS 上使用 `xattr -cr /Applications/Ragon.app`；Windows 11 系统上请关闭智能应用控制）。
- **Mac 节点无网络审计：** 网络审计仅适用于 Linux 节点（strace）和 Windows 节点（自 0.9.10.1 起）；Mac 节点安装程序会跳过审计并说明原因。计划在 0.9.11 中提供 macOS 审计。Mac 引擎包采用临时签名，未经 Apple 公证；安装程序会将其与发布版的签名校验和进行核对。
- **Mac 节点（0.9.10.1）：仅在可信网络上使用。** Mac 节点在端口 8000 上向其本地网络中的每台电脑提供模型服务，且目前前面没有任何防护层：与 DGX Spark 节点不同，它没有模型网关，因此不检查登录或 API 密钥，不使用 HTTPS，也不按用户统计请求数。它目前也不会对标记为公共的网络做出响应：该端口在那里同样保持开放。仅在你信任的家庭或办公网络上运行 Mac 节点。在其他任何网络上，请停止该节点，或开启系统防火墙并阻止传入连接，并使用 `--no-advertise` 安装，以免其他电脑被告知该节点的存在。
