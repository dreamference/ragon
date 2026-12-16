## Ragon 0.9.10.1

**Ragon 0.9.10.1 bổ sung hai nút: một PC Windows 11 dùng AMD Ryzen AI Max và một máy Mac Apple silicon (M5 Max, M5 Pro).** Cả hai phục vụ cùng mô hình như các nút khác, và các máy khách trong mạng của bạn tự tìm thấy chúng. Các engine vẫn là của 0.9.10, không thay đổi.

### Những gì bạn nhận được

- **Nút Windows:** `install.ps1 -Role node` cài nút dưới dạng dịch vụ Windows khởi động cùng PC, kể cả khi không ai đăng nhập. Máy khách tìm thấy nó trên mạng riêng, ghép cặp với nó, chạy việc trên nó và giao cho nó các tác vụ Night Shift; một nút DGX Spark có thể sao chép mô hình của mình sang nó (`sync-model`, tiếp tục theo hash sau khi bị gián đoạn). Dịch vụ dừng engine khi PC thiếu bộ nhớ và khởi động lại khi bộ nhớ trở lại.
- **Nút Mac Apple silicon:** `install.sh --role node` trên macOS 27.2 trở lên cài nút dưới dạng dịch vụ hệ thống khởi động cùng Mac, kể cả khi không ai đăng nhập, và phục vụ mô hình cho mạng cục bộ của bạn trên cổng `8000`.
- **Ghép cặp và Night Shift từ mọi máy khách:** máy khách Linux, macOS và Windows ghép cặp với một nút và giao cho nó các tác vụ Night Shift chỉ bằng `ragon`, không cần `ragon-admin`.

### Trước và sau khi bạn cập nhật

1. **Cập nhật:** cập nhật máy khách hoặc nút Windows bằng `ragon update`, hoặc chạy lại trình cài đặt của bản phát hành (`install.sh`, `install.ps1`).
2. **Nút Mac:** cập nhật bằng cách chạy lại `install.sh --role node`; `ragon update` trên Mac chỉ cập nhật máy khách của chính bạn.

### Vấn đề đã biết

- **Nút Windows chưa có tìm kiếm web, giọng nói, tìm kiếm hình ảnh và forge:** nút phục vụ mô hình, việc và Night Shift; bốn tính năng này sẽ có trong 0.9.11. Tìm kiếm web riêng của máy khách vẫn hoạt động.
- **Nút Mac: chỉ phục vụ mô hình.** Nó không chạy việc, không nhận ghép cặp, sao chép mô hình hay tác vụ Night Shift, và chưa có tìm kiếm web, giọng nói, tìm kiếm hình ảnh, forge hay kiểm tra mạng. Chỉ dùng nó trên mạng tin cậy: giống engine Mac của 0.9.10, nó không kiểm tra đăng nhập hay khóa API trên cổng `8000`.
- **Bộ nhớ khi rảnh trên Windows (W2)** từ 0.9.10 vẫn không đổi: một engine rảnh với ngữ cảnh 32K giữ nhiều hơn mục tiêu 1,1–1,5 GiB.
