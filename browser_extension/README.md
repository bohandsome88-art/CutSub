# CutSub Web AI — Gemini Web và ChatGPT Web

Extension này kết nối trực tiếp với ứng dụng CutSub độc lập. Không cần mở CapCap, chạy Python, Ollama hoặc máy chủ dịch riêng. Gemini Web/ChatGPT Web dùng phiên đăng nhập của bạn trong trình duyệt; khác với Google AI Studio/OpenAI API.

## Lịch sử 1.1.5 — thao tác và kích thước theo CapCap

- Cửa sổ dịch riêng **960 × 760**, đúng kích thước CapCap gốc, cho cả cửa sổ chạy nền và cửa sổ mở bằng nút của extension.
- Phần chọn ô/nút và các kiểm tra bổ sung đã được hoàn tác ở1.1.6 theo mã lưu trước tính năng tự tìm; các thay đổi khác của1.1.5 vẫn giữ.
- ChatGPT dùng đường dẫn `?temporary-chat=true` như CapCap, không đợi thêm banner có thể thay đổi theo giao diện/ngôn ngữ. Nếu có nút chế độ tạm thời đang tắt, extension bật và đợi nút đổi trạng thái. Đây là cách chọn chế độ bằng đường dẫn của CapCap; không phải phép xác minh độc lập thiết lập lưu lịch sử của tài khoản. Gemini giữ cách bật và nhận diện trạng thái tạm thời của CapCap.
- Giữ bảo vệ renderer khi dùng được. Nếu quyền debugger không có hoặc DevTools khác đang giữ tab, extension tiếp tục đường nhập của CapCap. Khi đó không bảo đảm trang vẫn chạy đều nếu browser bị che kín hoặc thu nhỏ.
- Lỗi chuẩn bị trang/ô nhập/Gửi, đóng cửa sổ hoặc hết thời gian được giữ ở popup tới lần dịch tiếp theo để bạn đọc nguyên nhân. Hủy chủ động không hiện thành lỗi.
- Tải lại extension, xác nhận **1.1.5**, rồi đóng các cửa sổ dịch cũ do CutSub tạo trước khi thử lại. Giữ cấu hình, dự án và dữ liệu portable. Các ghi chú 1.1.3/1.1.4 bên dưới là lịch sử; quy tắc 1.1.5 này được ưu tiên khi khác nhau.

## Bản hiện hành 1.1.6 — hoàn tác tự tìm ô nhập/nút Gửi

Theo yêu cầu, đã bỏ lớp tự tìm ô/nút bằng ý nghĩa nhãn, chấm điểm cùng vùng, từ chối khi nhiều ứng viên và kiểm tra toàn bộ chữ ngay trước Gửi. Khôi phục nguyên phần mã chọn ô, nhập, gửi và kiểm tra chat mới từ bản lưu trước khi thêm tính năng đó.

ChatGPT dùng lại thứ tự selector có sẵn và cách bấm Gửi trước đây. Gemini dùng lại nút Gửi theo selector; nếu không có nút thì dùng Enter như bản trước. Giữ browser960×760, kết nối CutSub, chống kết quả muộn, trạng thái lỗi và bản sửa dự phòng Google→Bing trong ứng dụng.

Bấm Reload extension, xác nhận1.1.6, đóng các cửa sổ dịch cũ do CutSub tạo rồi thử lại. Lượt này không thay cutsub.exe hoặc dữ liệu portable. Kiểm thử extension hiện hành128/128 đạt;4 ca hành vi hoàn tác đã được kiểm tra thất bại trước rồi đạt sau khôi phục. Dịch trên tài khoản Gemini/ChatGPT thật vẫn cần người dùng thử sau Reload.

## Cài extension

1. Mở Chrome, Edge hoặc Cốc Cốc, vào trang quản lý extension (`chrome://extensions` hoặc `edge://extensions`).
2. Bật Developer mode / Chế độ dành cho nhà phát triển, chọn Load unpacked / Tải tiện ích đã giải nén.
3. Chọn thư mục `browser_extension` đi kèm cạnh `cutsub.exe`, nơi chứa `manifest.json`.
4. Tự mở và đăng nhập Gemini hoặc ChatGPT. CutSub không đăng nhập thay bạn.

## Tự động kết nối và dịch

1. Trong bảng dịch của CutSub, chọn **Gemini Web** hoặc **ChatGPT Web**.
2. Extension tự kết nối khi bảng dịch đang mở; không cần nhập mã. Cầu nối chỉ nghe tại `127.0.0.1:18766`.
3. Đợi CutSub báo đã kết nối. Chọn nguồn và ngôn ngữ đích.
4. Chọn mẫu nội dung và sửa trực tiếp **System Prompt (có thể sửa):** nếu cần. Nội dung mẫu được hiển thị sẵn.
5. **Tự động phát hiện ngữ cảnh hội thoại và đại từ** bật bước phân tích nhân vật/xưng hô. **Kiểm tra nhân vật xưng hô trước khi dịch** cho phép dừng sau phân tích để bạn sửa và duyệt quy tắc. Bỏ chọn bước kiểm tra thì phân tích xong sẽ dịch tiếp; tắt tự động phát hiện thì bước kiểm tra cũng tắt.
6. Bấm Dịch, kiểm tra bản xem trước rồi Apply; Undo vẫn là một bước.

Extension tự kết nối lại sau khi CutSub khởi động lại. CapCap vẫn dùng cầu nối riêng ở cổng 18765; hai ứng dụng không chia sẻ tác vụ.

Khi nâng từ bản extension 1.0 có nhập mã lên bản 1.1: gỡ bản CutSub extension cũ trong trang quản lý extension, rồi nạp lại thư mục đi kèm bản chạy mới. Bản này có định danh ổn định để khớp cấu hình kết nối tự động với CutSub.

## Dự phòng khi bước phân tích nhân vật bị lỗi

Bản chạy đi kèm bản sửa 30/11/2026 bổ sung đường bị thiếu: khi ChatGPT/Gemini Web lỗi ngay ở bước phân tích và bạn đã bật **Cho phép dự phòng Google → Bing**, CutSub chuyển sang dịch bằng Google, rồi Bing nếu Google lỗi. Khi không phân tích được, kết quả không có quy tắc nhân vật/xưng hô do AI học; chương trình ghi cảnh báo rõ điều này và tiếp tục phần dịch dự phòng, kể cả khi tùy chọn kiểm tra phân tích trước dịch đang bật. Ngữ cảnh/quy tắc bạn đã cung cấp không bị xóa.

Khi lỗi sau một số dòng thành công, chỉ các dòng chưa xác thực được chuyển dự phòng; không dịch lại hoặc ghi đè các dòng đã đúng. Hủy chủ động, nguồn thay đổi, lỗi cấu hình và chế độ Viết lại không bị chuyển sang dịch cơ bản. Bản sửa này cần **cutsub.exe mới**, không chỉ Reload extension.

## Cửa sổ và giới hạn

- Chọn **1** trong CutSub để dịch tuần tự: bước phân tích, duyệt lại và các batch dịch giữ chung một phiên/tab. Chỉ tạo chat mới khi cần thử lại đầu ra sai định dạng hoặc chia batch để khôi phục. Mỗi phần batch được chia bắt đầu chat mới, thử một lần; phần đã xác thực được giữ lại, còn phần lỗi được chuyển dự phòng nếu đã bật.
- Chọn **2–4** để dịch song song: mỗi luồng có phiên/tab riêng, tái sử dụng qua các batch; mỗi batch bắt đầu chat mới với cùng lời nhắc và ngữ cảnh đã duyệt. Không mở một cửa sổ mới cho từng batch.
- Mặc định dùng cửa sổ riêng; popup có thể chuyển sang tab thường như CapCap. Chế độ một luồng/tab thường có thể dùng lại tab Gemini/ChatGPT đang mở. Các luồng song song được tách biệt. Hoàn tất/hủy sẽ dọn phiên; tab có sẵn của bạn được giữ, chỉ tab/cửa sổ do CutSub tạo mới có thể bị đóng.
- Mỗi lần dịch hỗ trợ 1–4 batch đồng thời. Trang Web có thể giới hạn tài khoản hoặc yêu cầu bạn tự đăng nhập/xác minh.
- Chế độ tạm thời làm theo CapCap: ChatGPT chọn bằng đường dẫn riêng và kiểm tra nút tắt nếu trang hiển thị; Gemini đợi trạng thái tạm thời đang bật. Xem thay đổi 1.1.5 ở trên.
- Hủy dừng chờ và chặn áp kết quả muộn; không thể thu hồi nội dung đã gửi tới dịch vụ.
- Kiểm thử mã dùng fixture DOM và trình duyệt giả lập. Chạy dịch trên trang thật bằng tài khoản của bạn vẫn là bước nghiệm thu riêng.

Khi đã dùng extension 1.1, sau khi chép bản cập nhật hãy bấm **Reload / Tải lại** extension để nhận mã mới. Không cần gỡ và ghép nối lại. Các ô System Prompt, ngữ cảnh và phản hồi hỗ trợ cuộn bằng con lăn và kéo thanh cuộn bên phải.

## Kiểm thử dành cho người phát triển

`npm ci` rồi `npm test` trong thư mục này. Thư viện kiểm thử không cần cho người dùng chạy extension.

## Nguồn gốc

Port từ CapCap Web AI Translator Bridge. Xem NOTICE và giấy phép Apache-2.0 kèm theo. Bản CutSub có namespace/giao thức riêng và được triển khai bên trong CutSub.

## Cập nhật 1.1.3: browser bị che và áp dụng từng phần

- Sau khi chép bản mới, bấm **Reload / Tải lại** và cho phép quyền mới để giữ trang dịch hoạt động khi cửa sổ bị che kín. Chrome/Edge có thể hiển thị thông báo CutSub đang gỡ lỗi tab; quyền `debugger` chỉ được dùng để giữ renderer của tab đang dịch hoạt động. Extension tự nhả quyền khi xong, hủy hoặc lỗi và không đưa cửa sổ đó lên trước. Không bật DevTools trên cùng tab trong lúc dịch.
- Đóng tab/cửa sổ đang dịch sẽ báo lỗi cho luồng đó. Nếu đóng toàn bộ browser và extension cũng tắt, CutSub phát hiện mất nhịp kết nối trong khoảng 10 giây, dừng chờ và chặn kết quả muộn.
- Nếu một batch sau bị lỗi, sai hoặc thiếu kết quả, các batch trước đã được xác thực vẫn có thể sửa trong bản xem trước và bấm **Áp dụng** thành nhóm mới. Sau lỗi một phần, khung xem trước chỉ giữ các dòng đã xác thực để sửa. Chỉ những phụ đề đã được xác thực được thêm; nguồn và timing được giữ nguyên, Undo vẫn một bước. Nếu nguồn thay đổi, phải dịch lại trước khi áp dụng.
- Lựa chọn luồng ghi rõ **1 - Tuần tự** và **2/3/4 - Song song, cuộc trò chuyện riêng**.
- Đã kiểm tra renderer trên cửa sổ trung tính của Chrome, Edge và Cốc Cốc 156.0.8078.102. Chất lượng dịch và giao diện Gemini/ChatGPT bằng tài khoản thật vẫn cần bạn nghiệm thu.


## Cập nhật 1.1.4: dự phòng, dừng và ô nhập ChatGPT

- Bật **Cho phép dự phòng Google → Bing** trước khi bấm Dịch. Khi lỗi dịch, thiếu dòng hoặc đóng browser, chỉ những dòng còn thiếu mới chuyển sang Google, rồi Bing nếu Google lỗi. Dòng đánh số hợp lệ từ một câu trả lời đã kết thúc và phần chia batch đã xác thực được giữ lại; không đoán vị trí cho đầu ra thiếu số, trùng số hoặc số ngoài phạm vi.
- Sau lỗi hoặc bấm **Hủy**, phần đã xác thực vẫn sửa và Áp dụng được thành nhóm mới. Hủy là dừng toàn bộ tác vụ, không tự gửi tiếp sang Google/Bing; không nhận kết quả muộn. Giữ nguồn/timing và Undo một bước; không áp lại cùng một bản xem trước.
- Các bổ sung tự tìm ô nhập/nút Gửi của lượt1.1.4 đã được hoàn tác ở1.1.6. Xem mô tả bản hiện hành ở đầu tài liệu.
- CutSub hiển thị Google/Bing khi chuyển dự phòng. Nhật ký chỉ ghi số dòng, bước, thời gian đợi worker và độ trễ cập nhật giao diện; không ghi nội dung phụ đề, prompt hoặc khóa.
- Đã kiểm tra Google/Bing thật bằng câu mẫu trung tính ngày 30/11/2026; ChatGPT/Gemini bằng tài khoản thật, IME/DPI vẫn cần người dùng nghiệm thu.
