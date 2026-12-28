<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../../images/ragon-logo-dark-outlined.svg">
    <img src="../../images/ragon-logo-light-outlined.svg" alt="Ragon" width="280">
  </picture>
</p>

# Sánh ngang Anthropic và OpenAI trên phần cứng của chính bạn.

Ragon là agent lập trình kiêm trợ lý trò chuyện, chạy trong terminal hoặc trong một ứng dụng có cửa sổ riêng. Nó đọc, chỉnh sửa dự án của bạn và chạy test. Mô hình chạy trên một máy tính do bạn kiểm soát, gọi là node. Bạn có thể làm việc ngay trên node đó, hoặc kết nối đến nó từ một máy tính khác trong mạng của bạn.

Dành cho các nhà phát triển sở hữu hoặc dự định chạy DGX Spark, PC AMD Ryzen AI Max+ 395 hay máy tính Apple silicon, và không muốn gửi mã nguồn của mình lên đám mây.

[**Cài đặt**](#install) | [**Star Ragon trên GitHub**](https://github.com/dreamference/ragon)

## Vì sao chọn Ragon

- **Không cần tài khoản đám mây.** Bạn đăng nhập vào node của chính mình. Không tính phí theo token và không có telemetry về việc sử dụng. [Chi tiết về quyền riêng tư](https://ragon.dreamference.ai/docs/reference/privacy/).
- **Tìm kiếm web là tùy chọn.** Khi bạn hoặc agent yêu cầu một lượt tìm kiếm, truy vấn sẽ được gửi đến một công cụ tìm kiếm và có thể chứa văn bản từ dự án của bạn.
- **Chặn mạng đối với các lệnh của agent.** Trên Linux, nhập `/airgapped on`. Trên macOS, chạy `ragon airgapped default on` trong terminal, sau đó khởi động lại Ragon.
- **Kiểm tra các kết nối.** Trên node Linux có cài `strace`, `ragon-admin audit egress` cho thấy một phiên thử nghiệm đã kết nối đến những điểm nào trên mạng.
- **Mã nguồn mở, trọng số miễn phí.** Ragon được phát hành theo giấy phép AGPL v3. Mô hình mặc định của Ragon là Qwen3.8-27B, và trọng số được tải về miễn phí.

<a name="install"></a>
## Cài đặt

Để chạy mô hình, bạn chọn node của mình ở bên dưới. Đã có node sẵn rồi? Chuyển đến các lệnh cho client. Hãy dự trù 44 GB dung lượng đĩa trống trên node; một node Linux hoặc macOS sẽ tải xuống khoảng 20 GB trọng số mô hình.

Thiết lập node cần quyền quản trị viên. Bạn có thể [đọc trước trình cài đặt cho Linux và macOS](https://github.com/dreamference/ragon/releases/latest/download/install.sh).

### Node: DGX Spark hoặc hệ thống 128 GB tương thích

Trên DGX Spark, hãy dùng DGX OS 7 hoặc Ubuntu 24.04 được hỗ trợ, cùng với Docker và NVIDIA Container Toolkit. Với một máy tính 128 GB dùng AMD Ryzen AI Max+ 395 trên Ubuntu 24.04, hãy làm theo [hướng dẫn thiết lập AMD](https://ragon.dreamference.ai/docs/nodes/amd-linux/) để dành riêng bộ nhớ cho đồ họa và kiểm tra kernel cùng Docker Engine trước khi chạy cùng một lệnh.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash
```

Khi trình cài đặt báo rằng máy chủ đã khởi động, hãy mở terminal trong thư mục dự án của bạn và chạy `ragon`:

```bash
cd your-project && ragon
```

Nếu máy không đủ điều kiện làm node, trình cài đặt có thể chỉ cài client mà thôi, vì vậy hãy đọc phần tóm tắt của nó.

### Node: Máy tính Apple silicon dùng chip M5 trở lên

Cần macOS 27.2 trở lên và Apple Command Line Tools (`xcode-select --install`). Thêm `--dry-run` sau `--role node` để xem trước các bước.

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role node
```

### Node: Windows 11 với AMD Ryzen AI Max+ 395 (64 GB trở lên)

Bản xem trước chưa ký số: Smart App Control phải tắt. Chạy trong PowerShell được mở với quyền quản trị viên. Một node Windows mới lấy trọng số mô hình từ một node Ragon chạy Linux ([hướng dẫn về node Windows](https://ragon.dreamference.ai/docs/nodes/windows/)).

```powershell
& ([scriptblock]::Create((irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1))) -Role node
```

### Client: Linux hoặc macOS

Linux (x86-64 hoặc Arm64), hoặc macOS 12 trở lên:

```bash
curl -fsSL https://github.com/dreamference/ragon/releases/latest/download/install.sh | bash -s -- --role client
```

### Client: Windows 11

Bản xem trước chưa ký số: Smart App Control phải tắt.

```powershell
irm https://github.com/dreamference/ragon/releases/latest/download/install.ps1 | iex
```

Chi tiết: [những gì máy của bạn cần](https://ragon.dreamference.ai/docs/get-started/system-requirements/) và [hướng dẫn cài đặt](https://ragon.dreamference.ai/docs/get-started/installation/).

## Tốc độ đo được

| Máy | Tốc độ viết | Tốc độ đọc (prompt 32K token) | Ngày đo | Phương pháp |
|---|---|---|---|---|
| NVIDIA DGX Spark, 128 GB | 68.2 tok/s | khoảng 2190 tok/s | 2026-11-21 | [phương pháp](../../release/fit-measurements/2026-11-21-nvidia-gb10.md) |
| Apple silicon M5 Max, 128 GB | 80.6 tok/s | 934 tok/s | 2026-11-30 | [phương pháp](../../release/fit-measurements/2026-11-30-apple-m5-max-128.md) |
| Apple silicon M5 Pro, 64 GB | 45.6 tok/s | 434 tok/s | 2026-11-23 | [phương pháp](../../release/fit-measurements/2026-11-23-apple-m5-pro-64.md) |
| Windows 11 trên AMD Ryzen AI Max+ 395, 128 GB | 38 tok/s | 508 tok/s | 2026-11-30 | [phương pháp](../../release/fit-measurements/2026-11-30-amd-ryzen-ai-max-395-windows.md) |
| Linux trên AMD Ryzen AI Max+ 395, 128 GB | 38.1 tok/s | 450 tok/s | 2026-12-04 | [phương pháp](../../release/fit-measurements/2026-12-04-amd-ryzen-ai-max-395-linux.md) |

Tốc độ viết tính theo số token được sinh ra mỗi giây. Tốc độ đọc đo xem mô hình xử lý prompt nhanh đến mức nào. Mỗi liên kết phương pháp mô tả khối lượng công việc của máy.

## Bạn có thể làm gì với Ragon

- **Agent trong terminal.** Nó chỉnh sửa tệp, chạy lệnh và chạy test theo cài đặt sandbox và phê duyệt của bạn. Mô hình hỗ trợ tối đa 262144 token ngữ cảnh. Số token ngữ cảnh dùng được trong mỗi phiên phụ thuộc vào cấu hình node của bạn.
- **Night Shift.** Bật tính năng này trên node Linux của bạn, rồi thêm một tác vụ vào hàng đợi bằng `/night add`. Mỗi tác vụ cục bộ để lại một nhánh để bạn xem xét và hợp nhất.
- **Trò chuyện và hình ảnh.** Một DGX Spark 128 GB đã phục vụ mười cuộc trò chuyện đồng thời trong [đợt thử nghiệm ngày 2026-11-30](../../release/fit-measurements/2026-11-30-nvidia-gb10-conversations.md). Đầu vào hình ảnh cho mô hình hoạt động trên DGX Spark; các node AMD và Apple silicon nhận văn bản và mã nguồn.
- **Skill của bạn.** Ragon đọc các chỉ dẫn `SKILL.md` đủ điều kiện từ Claude Code, Gemini CLI, OpenClaw và Hermes. `ragon skill list` cho thấy những skill nào khả dụng.

## Star Ragon trên GitHub

Muốn tìm lại Ragon khi phần cứng của bạn đã sẵn sàng? Hãy mở [dreamference/ragon](https://github.com/dreamference/ragon) và chọn **Star**.

[Ragon không gửi gì cả](https://ragon.dreamference.ai/vi/privacy/)

---

NVIDIA, DGX và DGX Spark là nhãn hiệu của NVIDIA Corporation. AMD và Ryzen là nhãn hiệu của Advanced Micro Devices, Inc. Apple, Mac và macOS là nhãn hiệu của Apple Inc. Windows là nhãn hiệu của Microsoft Corporation. Ragon không có liên kết chính thức với bất kỳ công ty nào trong số này và cũng không được công ty nào trong số này chứng thực.
