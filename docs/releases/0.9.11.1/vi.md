## Ragon 0.9.11.1

**Ragon 0.9.11.1 sửa một lỗi có thể xóa tệp trong khi chỉnh sửa.** Mọi thứ khác giống như 0.9.11.

### Đã sửa

- **Chỉnh sửa không còn xóa tệp.** Khi mô hình viết một chỉnh sửa chuyển tệp đến chính đường dẫn của nó, Ragon đã xóa tệp mà vẫn báo thành công. Giờ đây đó là một chỉnh sửa bình thường và tệp vẫn còn.
- **Chỉnh sửa dừng lại trước khi làm mất văn bản.** Nếu một bước của chỉnh sửa sẽ thay thế hoặc xóa nội dung mà bước khác đã viết hoặc còn cần, Ragon từ chối chỉnh sửa đó và không thay đổi gì.

### Trước và sau khi cập nhật

1. **Cập nhật mọi máy tính mà bạn dùng Ragon:** chạy `ragon update`, hoặc chạy lại trình cài đặt (`install.sh`, `install.ps1`).
2. **Nếu một tệp đã bị xóa trong một phiên, hãy bắt đầu phiên mới sau khi cập nhật.** Bản cập nhật không khôi phục các tệp đã bị xóa.

### Sự cố đã biết

- Các sự cố đã biết của 0.9.11 cũng áp dụng cho phiên bản này, trừ lỗi xóa tệp. Xem [ghi chú của 0.9.11](https://github.com/dreamference/ragon/releases/tag/v0.9.11).
