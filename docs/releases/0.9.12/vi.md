## Ragon 0.9.12

**Ragon 0.9.12 cập nhật việc cách ly trình duyệt trên node và báo cáo của tác vụ đã lên lịch gửi đến điện thoại.**

### Những gì bạn nhận được

- **Khi bạn đăng xuất khỏi trang web, bạn vẫn ở trạng thái đăng xuất.** Trong 0.9.11, một lần làm mới đăng nhập còn đang trên đường có thể khôi phục phiên. Các hạn chế khác về làm mới đăng nhập của 0.9.11 cũng đã được khắc phục: bản sao cũ của mã làm mới trong một trình duyệt ngừng hoạt động khoảng 30 giây sau khi được thay thế, và một lần làm mới trả lời cho tài khoản khác sẽ kết thúc phiên. Dịch vụ tài khoản gián đoạn ngắn trong lúc trang làm mới đăng nhập không làm bạn bị đăng xuất.

### Trước và sau khi bạn cập nhật

- **Máy Linux mà bạn đã thêm bằng `ragon-admin node add` giờ chỉ trả lời node chính của nó và chính nó.** Trước đây, máy này vẫn trả lời mọi người trong mạng của bạn. Trang web riêng, ứng dụng máy tính và `ragon` của máy vẫn hoạt động trên chính máy đó. Nếu bạn đã thêm máy bằng 0.9.11 trở về trước, hãy chạy lại `ragon-admin node add` trên node chính khi cả hai máy đã có phiên bản này.
- **Trình duyệt cá nhân của bạn không bị đụng đến trên một node.** Ngay cả khi bạn làm việc trực tiếp trên một node có màn hình, các phiên trình duyệt trên máy có tệp `node-id` giờ luôn dùng trình duyệt sạch của Ragon thay vì kết nối vào trình duyệt của bạn.
- **Kết quả của tác vụ đã lên lịch chỉ được gửi đến điện thoại đã ghép nối khi bạn bật cho tác vụ đó.** Sau khi cập nhật, báo cáo của các tự động hóa gửi đến điện thoại mặc định là tắt; hãy thêm `bridge = true` vào đầu `~/.ragon/ragon-automations/<id>/ragon.toml` (`ragon automations list` hiển thị id) cho mỗi tác vụ cần gửi kết quả đến điện thoại của bạn.

### Vấn đề đã biết

- **Advisor trên hai DGX Spark đọc các câu hỏi dài chậm.** Giờ đây nó giữ trọng số ở 8 bit, viết nhanh hơn nhưng đọc câu hỏi chậm hơn khoảng 1,8 lần so với 16 bit: 206 giây so với 116 giây cho 40.000 token (hai DGX Spark, trung vị của mười câu hỏi; [tất cả số liệu](https://github.com/dreamference/ragon/blob/v0.9.12/docs/dev/advisor.md)). Bản phát hành tiếp theo sẽ khắc phục điều này. Nếu bạn chủ yếu hỏi những câu dài, hãy đặt `advisor_8bit_weights = false` trong `[features]` của cấu hình Dreamference trên cả hai máy rồi chạy lại `ragon-admin advisor setup` trên cả hai.
- **Không có ứng dụng máy tính mới cho Windows on Arm.** Bản phát hành này không có ứng dụng máy tính cho máy Windows có bộ xử lý Arm; ứng dụng bạn đã có vẫn giữ nguyên, không bị thay đổi hay gỡ bỏ. Bản phát hành có kèm chương trình terminal `ragon` cho những máy này.
