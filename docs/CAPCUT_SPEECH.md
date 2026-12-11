# STT và TTS CapCut trong CutSub

CutSub có thể tạo phụ đề và đọc văn bản qua dịch vụ CapCut. Mã giao thức,
danh mục giọng và xử lý âm thanh được tích hợp vào CutSub; khi sử dụng không
cần mở CapCap, cài Python hoặc tải model Whisper/Chatterbox.

## Tạo giọng nói

1. Mở công cụ **Text to speech / Văn bản thành giọng nói**.
2. Trong danh sách model, chọn **CapCut Web**.
3. Nhập nội dung; tìm giọng theo tên, mã hoặc ngôn ngữ, rồi chọn giọng.
4. Chọn tốc độ từ **0.5× đến 2×** và tạo giọng.

Âm thanh được chuyển thành WAV mono 16 kHz trong thư mục `audio` của project,
rồi được nhập vào bin và timeline qua luồng tạo giọng hiện có. Có thể nghe
bằng nút phát trên timeline và hoàn tác thao tác đặt clip.

## Nhận dạng lời nói thành phụ đề

1. Chọn clip âm thanh/video cần nhận dạng và mở **Captions / Phụ đề**.
2. Chọn nguồn âm thanh của clip và **CapCut Web** trong danh sách model.
3. Với tiếng Việt, chọn **Tiếng Việt**; với tiếng Anh, chọn **English**.
4. Bắt đầu nhận dạng. Nút hủy dừng riêng tác vụ nhận dạng.

Chỉ cửa sổ nguồn của clip được xử lý, theo audio stream đã chọn. Timestamp
được ánh xạ theo vị trí và tốc độ dương cố định của clip. Reverse và speed
curve chưa được hỗ trợ cho CapCut STT. Kết quả lỗi hoặc thiếu không được
đưa lên timeline như một lần nhận dạng thành công.

Các ngôn ngữ hiện có: Việt, Anh, Trung, Nhật, Hàn, Thái, Nga, Pháp và Đức.
**Auto** dùng luồng nhận dạng khác và có thể nhận sai tiếng Việt; nên chọn
ngôn ngữ cụ thể. Transcript với timestamp từng từ được giữ trong cache của
project; giao diện hiện đặt phụ đề theo câu.

Cấu hình mặc định là chunk 600 giây, overlap 2 giây, tối đa 5 worker. Có
thể chỉnh tại phần kết nối CapCut của công cụ phụ đề. Đổi cài đặt chỉ ảnh
hưởng tác vụ tiếp theo.

## CapCut PC trên Windows

**CapCut PC** dùng `sscronet.dll` từ một bản CapCut đã cài trên máy, trong
tiến trình worker riêng của CutSub. Đường dẫn có thể để trống để tìm tự
động, hoặc trỏ tới thư mục cài đặt, `CapCut.exe`, hay `sscronet.dll`.

DLL độc quyền của CapCut không được phân phối trong CutSub. Nếu không tìm
thấy DLL hoặc DLL không tương thích, tác vụ báo lỗi; không tự đổi sang
Web. Bản PC vẫn cần internet và vẫn gửi tác vụ tới dịch vụ cloud.

## Lưu ý sử dụng

- Cả Web và PC đều gửi văn bản/âm thanh đã chọn lên dịch vụ CapCut.
- Cấu hình và model local cũ vẫn được giữ; CapCut là lựa chọn bổ sung.
- Lỗi cloud được báo rõ; không tự đổi giọng hoặc chuyển sang provider khác.
- Đổi project, sửa clip gốc hoặc đổi timeline khi đang chờ có thể khiến kết
  quả bị coi là đã cũ; hãy chạy lại trên nội dung hiện tại.
- Trạng thái kiểm thử và những giới hạn chưa xác minh được ghi trong
  `state.md`; có mã PC không đồng nghĩa đã kiểm thử với mọi phiên bản DLL.
