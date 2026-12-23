## Ragon 0.9.11

**Ragon 0.9.11 cho phép bạn truy cập Ragon từ nhiều nơi hơn và chia sẻ nó với nhiều người hơn:** đăng nhập công ty, thêm hai ứng dụng nhắn tin nữa, và Ask trong Admin để giải thích một nút đang làm gì.

### Những gì bạn nhận được

- **Ask trong Admin.** Đặt một câu hỏi về nút của bạn bằng bất kỳ ngôn ngữ nào. Ask giải thích và liên kết tới trang nơi bạn thực hiện thay đổi. Nó đã được kiểm tra bằng tiếng Anh.
- **Đăng nhập công ty.** Mọi người có thể đăng nhập vào ứng dụng máy tính và terminal bằng chính nhà cung cấp OpenID Connect của công ty bạn. Trang web vẫn cần tên người dùng và mật khẩu Ragon. Nó ở trạng thái tắt cho đến khi một quản trị viên thiết lập nó.
- **Một trang web cho tất cả các nút của bạn.** Trang web được phục vụ bởi nút chính, và một nút phụ chuyển trình duyệt của bạn sang đó. Mọi trình duyệt đều đăng nhập bằng tên người dùng và mật khẩu Ragon.
- **Thêm cách để truy cập Ragon từ điện thoại của bạn:** KakaoTalk và WeChat, cùng các nhóm Signal mà bạn cho phép từng nhóm một. Các dịch vụ này không phải tất cả đều riêng tư; phần thiết lập cho bạn biết mỗi nhà cung cấp có thể đọc gì.

### Trước và sau khi bạn cập nhật

1. **Cập nhật:** cập nhật một máy khách hoặc một nút bằng `ragon update`, hoặc chạy lại trình cài đặt của bản phát hành (`install.sh`, `install.ps1`).
2. **Nút Mac:** để chuyển từ 0.9.10.1, chạy `install.sh --role node` lần nữa.
3. **Trang web:** chuẩn bị sẵn tên người dùng và mật khẩu Ragon của bạn. Nếu chưa có tài khoản, tạo nó trên nút bằng `ragon login`.
4. **Mặc định an toàn hơn:** các cài đặt sandbox và hook đã được tăng cường bảo mật.

### Vấn đề đã biết

- **Chỉ dùng một nút trên mạng gia đình nơi bạn tin cậy mọi thiết bị.** Trên một nút Linux hoặc Mac, địa chỉ thông thường của trang web bắt đầu bằng `http://`, nên việc đăng nhập và đổi mật khẩu không được mã hóa ở đó. Trên một thiết bị tin tưởng chứng chỉ của nút, mở trang bằng `https://` thay thế. Một bản sửa lỗi được lên kế hoạch cho 0.9.12.
- **Khi có vài nút, tự mở trang của nút chính.** Khi một nút phụ chuyển trình duyệt của bạn sang nút chính, một thiết bị khác trên mạng của bạn có thể trả lời thay nút chính và hiển thị một trang đăng nhập giả. Đánh dấu trang cho địa chỉ `https://` của riêng nút chính và dùng cái đó. Một bản sửa lỗi được lên kế hoạch cho 0.9.12.
- **Một máy chủ mô hình trên một máy khác có thể nhận khóa của nó ở dạng không mã hóa.** Nếu Ragon liên lạc với nó qua `http://`, tìm kiếm hình ảnh và Night Shift gửi khóa ở dạng đọc được. Giữ máy chủ mô hình trên cùng một máy tính, hoặc chỉ dùng điều này trên một mạng gia đình bạn tin cậy. Một bản sửa lỗi được lên kế hoạch cho 0.9.12.
- **Thẻ xem trước của ứng dụng máy tính có thể gây ra lưu lượng mạng khi `/airgapped on`.** Một trang web mở trong thẻ này vẫn có thể gây ra lưu lượng DNS và multicast qua WebRTC. 0.9.10.1 cũng vậy. Hãy đóng thẻ xem trước trong khi `/airgapped` đang bật. Việc sửa lỗi được lên kế hoạch cho 0.9.12.
- **Khi bật air gap, hãy chỉ định nút của bạn.** Dùng `ragon node use <name or address>`. Nếu không chỉ định nút nào, client vẫn tìm một nút trên mạng cục bộ của bạn và gửi prompt của bạn đến nút mà nó tìm thấy. Nó không tìm bên ngoài mạng cục bộ. 0.9.10.1 cũng tìm như vậy.
- **Việc đăng xuất có thể không được giữ nguyên khi một lần làm mới đăng nhập vẫn đang được xử lý.** Lần làm mới đó có thể khôi phục phiên, vì vậy trên máy tính dùng chung, hãy tải lại trang sau khi đăng xuất và kiểm tra rằng bạn đã đăng xuất. Nút cũng không kiểm tra xem hai phần của một lần đăng nhập có thuộc cùng một tài khoản hay không. Cả hai điều này đã có từ 0.9.10.1. Mới trong 0.9.11: một bản sao mã thông báo làm mới cũ hơn của trình duyệt có thể tiếp tục hoạt động chừng nào phiên của trình duyệt đó còn tồn tại. Một bản sửa lỗi được lên kế hoạch cho 0.9.12.
- **Trang web chưa mở được bằng đăng nhập công ty.** Sau khi đăng nhập công ty, trang web yêu cầu tên người dùng và mật khẩu Ragon. Người chỉ có tài khoản công ty có thể dùng ứng dụng máy tính hoặc terminal. Bản sửa lỗi được dự kiến cho 0.9.12.
- **Admin trong ứng dụng máy tính không mở được với tài khoản đăng nhập bằng đăng nhập công ty.** Thay vào đó, hãy mở Admin trên trang web bằng tên người dùng và mật khẩu Ragon được thiết lập cho tài khoản đó. Bản sửa lỗi được dự kiến cho 0.9.12.
- **Ứng dụng máy tính không hiển thị nút Admin trên nút không có tài khoản.** Bản sửa lỗi được dự kiến cho 0.9.12.
- **Signal cần một nút có tài khoản.** Trên một nút không có tài khoản, Signal không thể được thiết lập; hãy bật tài khoản trước. Một bản sửa lỗi được lên kế hoạch cho 0.9.12.
- **Một nút Mac cần chip Apple M5 trở lên.** Nó không khởi động trên M1, M2 hay M4, và M3 chưa được đo. Các Mac M4 trở về trước hoạt động như máy khách. Các Mac M4 và M3 sẽ trở lại làm nút trong 0.9.12. Hỗ trợ M2 được lên kế hoạch cho 0.9.12.
- **Trên nút Mac, một prompt dài có thể nhận từ đầu tiên bị sai.** Chúng tôi thấy điều này ở một prompt khoảng 32.000 token, khi Neural Engine đang hỗ trợ đọc prompt; tần suất xảy ra vẫn chưa được đo. 0.9.10.1 có cùng engine. Một bản sửa lỗi được lên kế hoạch cho 0.9.12.
- **Trên nút Mac, một câu trả lời ngắn có thể chứa một `</think>` thừa rồi tự lặp lại.** Chúng tôi thấy điều này trong một bài kiểm tra với một câu hỏi ngắn; bản thân câu trả lời lần nào cũng đúng. 0.9.10.1 cũng vậy.
- **Các nút Windows và Mac vẫn làm ít hơn một nút DGX Spark.** Chúng không có tìm kiếm web, giọng nói, tìm kiếm hình ảnh hay forge, và không nhận hình ảnh. Một nút Mac cũng không nhận ghép cặp, sao chép mô hình hay các tác vụ Night Shift.
- **Nút Mac không nhận tác vụ đám mây.** Tác vụ mà `ragon cloud` đặt lên nút Mac sẽ kết thúc ở trạng thái thất bại. Hãy chạy tác vụ đám mây trên nút Linux.
- **Tự động hóa theo lịch chỉ chạy trên Linux trong bản phát hành này.** Trên Mac và Windows, ứng dụng máy tính sẽ lưu được tự động hóa, nhưng không chạy nó. Bản sửa lỗi được dự kiến cho 0.9.12.
- **Khi kết nối tới nút im lặng giữa chừng một câu trả lời, máy khách có thể chờ mãi không dừng.** Trong các bài kiểm tra của chúng tôi trên macOS và Windows, nó vẫn đang chờ khi chúng tôi dừng nó sau 10 phút. Hãy dừng nó và tiếp tục lại phiên. Nếu kết nối bị mất ngay từ đầu, có thể không có phiên nào để tiếp tục; khi đó hãy hỏi lại. 0.9.10.1 cũng vậy.
- **Trên Windows, các lệnh và thay đổi tệp mất nhiều thời gian hơn.** Ragon giờ đây khởi động PowerShell trước và sau mỗi lệnh, sau mỗi thay đổi tệp và khi kết thúc câu trả lời. Trên một PC thử nghiệm có PowerShell khởi động chậm, mỗi lần khởi động mất khoảng 1,8 giây. Một bản sửa lỗi được lên kế hoạch cho 0.9.12.
- **Trên Windows, gỡ cài đặt sau khi cập nhật vẫn để lại thư mục cài đặt.** Nếu Ragon đã được cập nhật bằng `ragon update`, `ragon uninstall` để lại một tệp `.install.lock` rỗng trong thư mục đó; hãy tự xóa thư mục. 0.9.10.1 cũng vậy.
- **`ragon desk undo` chưa hoạt động trên Windows.** Ở đó không có ảnh chụp nhanh nào được lưu trước khi Ragon thay đổi tệp, vì vậy hãy tự sao chép các tệp quan trọng trước.
- **Ask chỉ tư vấn trong 0.9.11.** Nó giải thích và liên kết tới trang nơi bạn thực hiện một thay đổi, và nó có thể sai. Trong bài kiểm tra an toàn và chất lượng trong trình duyệt, nó vượt qua 44 trong số 45 câu hỏi bắt buộc; câu còn lại không đạt do thiết lập bài kiểm tra, và không có hành động mất an toàn nào được thấy.
