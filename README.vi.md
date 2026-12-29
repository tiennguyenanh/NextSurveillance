# NextSurveillance

**Biến NAS Synology thông thường thành đầu ghi camera chuyên nghiệp. Lựa chọn miễn phí thay cho Synology Surveillance Station, không phải mua giấy phép camera.**

Không cần dòng DVA chuyên dụng: nhận ra người, xe và vật nuôi hoàn toàn bằng CPU, hoặc bằng GPU tích hợp sẵn trong CPU Intel. Dùng được cả trên Xpenology.

Phiên bản 0.2.38 · [English](README.md)

![Xem trực tiếp](images/live.jpg)

## Ứng dụng này làm gì
Kết nối các camera IP bạn đang có, hãng nào cũng được miễn hỗ trợ RTSP hoặc ONVIF. NextSurveillance cho xem trực tiếp, ghi hình vào NAS, nhận ra người, xe, vật nuôi và giúp tìm lại đúng lúc có chuyện. Mọi thứ nằm trên NAS của bạn: không đám mây, không tài khoản trực tuyến, không Docker. Hợp với gia đình, cửa hàng và văn phòng nhỏ.

## Thay thế cho cái gì
Synology Surveillance Station, trên DSM 7.2 trở lên (x86_64).

| | Surveillance Station | NextSurveillance |
|---|---|---|
| Số camera | Kèm 2 giấy phép trên phần lớn NAS, thêm camera phải mua thêm | Không cần giấy phép, NAS chạy được bao nhiêu thì thêm bấy nhiêu |
| Giá | Trả tiền cho từng camera thêm | Miễn phí, ở nhà và trong nội bộ công ty |
| Nhận dạng người, xe ngay trên NAS | Cần dòng máy DVA | NAS x86_64 nào cũng được, bằng CPU hoặc GPU Intel |
| Ứng dụng di động | DS cam | Sắp ra mắt, hiện dùng trình duyệt điện thoại |
| Khuôn mặt, biển số, PTZ, thông báo | Có, một phần tuỳ dòng máy | Sẽ có sau |

## Cài được trên NAS nào
Mọi NAS dùng **CPU Intel hoặc AMD (x86_64)** chạy **DSM 7.2 trở lên**.

| | Ví dụ | Nhận dạng chạy bằng |
|---|---|---|
| Synology CPU Intel có GPU tích hợp | DS224+, DS423+, DS220+, DS420+, DS720+, DS920+, DVA1622 | GPU Intel hoặc CPU |
| Synology CPU AMD, hoặc Intel không có GPU | DS723+, DS923+, DS1522+, DS1621+, DS1821+ | CPU |
| DVA3221 | | CPU, hoặc GPU Intel khi cài thêm [driver riêng](https://github.com/tiennguyenanh/dsm-intel-gpu) (bản thử nghiệm) |
| Xpenology | Máy tính hay máy chủ tự ráp | CPU, hoặc GPU Intel (đời 5 đến 10) nếu bản DSM bạn chọn có driver i915 |
| NAS dùng chip ARM | DS124, DS223, DS223j, DS423 | Không cài được |

Chạy được bao nhiêu camera tuỳ CPU. Máy chậm thì app tự chuyển sang mô hình nhẹ hơn. Đến nay app mới được thử trên hệ DVA3221 với CPU Intel Core i5; bạn chạy trên máy khác thì cho biết kết quả ở mục Issues nhé.

## Chức năng
| | |
|---|---|
| **Xem trực tiếp** | 1, 4, 8 hoặc 16 camera trên một màn hình, có tiếng, có toàn màn hình. Dùng WebRTC để trễ ít, mạng chặn thì tự chuyển sang HLS |
| **Ghi hình** | Liên tục 24/7, khi có chuyển động, chỉ khi có người, xe hay vật nuôi, hoặc theo giờ và ngày trong tuần. Lưu nguyên hình camera gửi về nên tốn ít CPU, không giảm chất lượng |
| **Nhận dạng thông minh** | Người, ô tô, xe máy, xe đạp và vật nuôi, có khung và nhãn khi xem trực tiếp lẫn xem lại. Chạy bằng CPU hoặc GPU Intel có sẵn trong CPU. Không thu phí thuê bao |
| **Tự học theo từng camera** | Bấm Đúng hoặc sửa loại của sự kiện, camera đó sẽ bớt lặp lại lỗi cũ. [Cách hoạt động](#tự-học-từ-xác-nhận-của-bạn) |
| **Vùng theo dõi** | Vẽ ngay trên hình chỗ cần để ý |
| **Sự kiện** | Danh sách có ảnh, lọc theo camera, loại và ngày, bấm một cái là xem đúng lúc đó |
| **Xem lại** | Thanh thời gian từng giờ, nhảy tới sự kiện trước/sau, đổi tốc độ, tải đoạn phim |
| **Lưu trữ** | Chọn ổ, thư mục và giới hạn (số ngày hoặc GB) cho từng camera. Tự xoá bản cũ, đổi chỗ lưu thì bản ghi cũ dời theo |
| **Tìm camera** | Tự dò trong mạng (ONVIF) và điền sẵn địa chỉ. Nhận cả RTSP, RTMP, SRT, WHEP, HLS và MPEG-TS qua UDP, hình H.264 hoặc H.265 |
| **Bảo mật** | Chạy không cần quyền quản trị, chặn dò mật khẩu, không hiện lại mật khẩu camera, không gửi gì ra Internet |
| **Xem từ ngoài** | Qua VPN, hoặc tên miền riêng bằng reverse proxy của DSM |
| **Ngôn ngữ** | Có sẵn 10 thứ tiếng, tự thêm hoặc sửa ngay trong app |
| **Trình duyệt điện thoại** | Mọi trang đều vừa màn hình nhỏ |

![Sự kiện](images/events.jpg)

![Xem lại](images/playback.jpg)

## Tự học từ xác nhận của bạn
Mỗi camera nhìn một cảnh khác nhau: con mèo sát ống kính, dây phơi quần áo, xe đồ chơi ngoài sân. Vì vậy từng camera học riêng, theo điều bạn chỉ cho nó.

1. Mở một sự kiện rồi bấm **Đúng**, hoặc chọn lại cho đúng: người, xe hai bánh, ô tô, vật nuôi, hay **Không có gì**. App cũng đưa ra vài hình nó chưa chắc để hỏi bạn, bỏ qua cũng được.
2. Khi có ít nhất hai câu trả lời giống nhau, camera đó tự điều chỉnh:
   - phân biệt người với vật nuôi tốt hơn trong khung cảnh của nó
   - thôi báo cùng một lỗi ở cùng một chỗ, ví dụ áo treo trên móc bị nhận thành người. Ai đi từ nơi khác tới chỗ đó vẫn được báo
3. Danh sách sự kiện cũng hiện theo loại bạn đã sửa.

Lỡ bấm nhầm một lần thì không ảnh hưởng gì, và app không đổi ngưỡng nếu việc đó làm sót người bạn đã xác nhận. Muốn camera quên hết thì bấm **Xoá phần đã học**. Câu trả lời nằm trên NAS của bạn, không gửi đi đâu.

Những gì phần này không làm: không huấn luyện lại mô hình nhận dạng, không học loại vật mới, không nhận ra người đó là ai.

## Sắp ra mắt
- **Ứng dụng di động** (làm trước)
- Thông báo về điện thoại khi có người
- Điều khiển camera xoay (PTZ)
- Nhiều người dùng, mỗi người một quyền
- Nhận dạng khuôn mặt và biển số
- Card NVIDIA, với driver mới hơn (550) cho máy DVA3221

Chưa có ngày cụ thể. Bạn cần gì nhất thì viết vào mục Issues.

## Cài đặt
Package Center → Manual Install → chọn tệp `.spk`. Bấm icon NextSurveillance trong DSM (hoặc mở `http://<địa-chỉ-NAS>:5678`), đặt mật khẩu, thêm camera
bằng nút Tìm camera (ONVIF) hoặc tự nhập địa chỉ (RTSP, RTMP, SRT, WHEP, HLS, MPEG-TS qua UDP; hình H.264/H.265). Bản ghi mặc định nằm trong thư mục chia sẻ `NextSurveillance`; gỡ gói không xoá bản ghi.

## Cổng và tên miền
Lần chạy đầu app tự dò: dãy 5678–5683 trống thì dùng, có ứng dụng khác thì lấy dãy khác (8900 trở đi). Icon trên DSM mở đúng cổng đã chọn. Đổi ở Cài đặt → Cổng và tên miền.
Cổng đầu là trang web (TCP); cổng thứ năm (5682, UDP và TCP) là xem trực tiếp WebRTC, bị chặn thì tự chuyển sang HLS đi chung cổng web. Các cổng còn lại chỉ nghe trong máy.

Trang web dùng HTTP nên đừng mở thẳng ra Internet. Xem từ ngoài bằng một trong hai cách:
- **VPN** (Tailscale, WireGuard…): an toàn nhất, không phải mở cổng nào.
- **Tên miền con qua Reverse Proxy của DSM**: Control Panel → Login Portal → Advanced → Reverse Proxy → Create. Nguồn: HTTPS, `cam.tenmien.com`, 443. Đích: HTTP, `localhost`, cổng của app. Chọn chứng chỉ cho tên miền ở Security → Certificate.
  Dạng thư mục con (`tenmien.com/cam`) không dùng được. Lần đầu phải đặt mật khẩu từ mạng trong nhà rồi mới mở tên miền.

## Bảo mật
- Chạy bằng người dùng riêng của gói, không có quyền quản trị. Không gửi gì ra ngoài.
- Sai mật khẩu 8 lần trong 5 phút thì địa chỉ đó phải chờ. Mật khẩu đầu tiên chỉ đặt được từ mạng trong nhà.
- Mật khẩu camera nằm trong tệp chỉ gói đọc được, không hiện lại trên trang web và không ghi vào nhật ký.
- Mật khẩu camera chỉ được gửi tới chính camera đó. Luồng RTSP thường không mã hoá, nên để camera ở mạng riêng nếu được.

## Điện thoại
<img src="images/phone.jpg" width="240" alt="Trên điện thoại">

**Ứng dụng di động sắp ra mắt.** Hiện giờ xem bằng trình duyệt trên điện thoại (Safari, Chrome), giao diện đã làm vừa màn hình nhỏ. Không dùng được với DS cam của Synology.
iPhone bật Chế độ nguồn điện thấp thì Safari không cho video tự chạy: chạm vào màn hình một lần là các camera cùng chạy.

## Ngôn ngữ
Có sẵn: Tiếng Việt, English, 简体中文, 繁體中文, 日本語, 한국어, Deutsch, Français, Español, Português (Brasil). App tự chọn theo trình duyệt, đổi trong Cài đặt → Ngôn ngữ.

Tám ngôn ngữ ngoài tiếng Việt và tiếng Anh là **bản dịch máy, chưa có người bản xứ soát**. Rất mong cộng đồng sửa giúp.

- Sửa hoặc thêm ngôn ngữ ngay trong app: Cài đặt → Ngôn ngữ → tải tệp, sửa phần chữ, nạp lại. Không phải cài lại app, và cập nhật app không làm mất bản đã nạp.
- Ngôn ngữ mới: đổi `_lang` (mã, ví dụ `it`) và `_name` (tên, ví dụ `Italiano`). Câu chưa dịch hiện tiếng Anh.
- Giữ nguyên dấu `#` và `@`: app điền số vào đó. Tệp chỉ chứa chữ, app không chạy mã trong tệp.
- Muốn góp bản dịch cho mọi người: gửi tệp vào thư mục `web/lang`.

## Nhận dạng
Chạy bằng CPU, hoặc GPU Intel có sẵn trong CPU (đời 5 đến 10) nếu DSM có driver i915. GPU lỗi 2 lần liền thì tự về CPU;
mỗi lần nạp đều kiểm tra bằng ảnh mẫu. DVA3221 và Xpenology nền denverton cần cài thêm [driver riêng](https://github.com/tiennguyenanh/dsm-intel-gpu), hiện là bản thử nghiệm; không có thì chạy bằng CPU. Nên khai địa chỉ **luồng phụ**: thiếu nó thì chỉ các khung hình khoá được kiểm tra.
Xe đỗ yên không được báo; người thì chỉ cần có cử động. Có thể vẽ vùng theo dõi cho từng camera.
Mô hình RF-DETR Nano, tự lùi về YOLOX-Tiny khi máy chậm (trên 350 ms mỗi hình).
Mỗi lần nhìn gồm toàn cảnh, rồi phóng to tối đa một chỗ còn ngờ hoặc có cử động để xét lại trước khi quyết định.
Người và vật nuôi được phân biệt theo điểm cộng dồn qua nhiều hình; còn ngờ thì phóng to xem lại trước khi báo. Camera không chọn Pet thì ngờ vẫn tính là người.
Khung khi xem trực tiếp: xanh = đứng yên, đỏ = di chuyển, vàng nét đứt = chuyển động chưa rõ là gì.
Giới hạn đã biết: người cúi gập, bị che nhiều hay nhìn thẳng từ trên xuống có thể bị bỏ sót.
Ảnh, danh sách sự kiện và khung nhận dạng nằm trong vùng dữ liệu riêng của gói (không hiện trong File Station, gỡ gói thì có thể mất), giữ cùng thời gian với bản ghi (camera không đặt số ngày: ít nhất 30 ngày).

## Cách ghi hình (chọn cho từng camera)
Liên tục, khi có chuyển động, khi có người/xe chuyển động, theo giờ và ngày trong tuần, hoặc không ghi.
Hai kiểu "khi có" ghi từng đoạn 30 giây rồi xoá đoạn không có gì sau khoảng 1–2 phút, nên giữ được cả lúc trước sự kiện.
Đoạn nào bộ nhận dạng không theo dõi trọn vẹn thì luôn được giữ.

## Lưu trữ
Mỗi camera có thư mục mang đúng tên của nó; đổi tên camera thì thư mục đổi theo, trùng tên thì thêm số, ký tự không dùng được thì thay bằng dấu gạch.
Mỗi camera chọn được ổ, thư mục và giới hạn (không giới hạn, theo GB, theo số ngày); trang sửa camera ước lượng số ngày hoặc số GB.
Muốn ghi vào thư mục chia sẻ khác: Control Panel → Shared Folder → Edit → Permissions → “System internal user” → NextSurveillance: Read/Write.
Đổi chỗ ghi mặc định trong Cài đặt thì mọi camera chuyển theo; bản ghi cũ được dời dần, bản mới trước, và dừng khi ổ mới gần đầy.
Ổ bị rút hay mất quyền thì trong khoảng một phút camera tạm ghi về thư mục `NextSurveillance`, ổ trở lại thì tự quay về.
NextSurveillance chỉ xoá tệp do nó đặt tên (`<tên camera>/<ngày>/giờ_số.mp4`), không đụng tệp khác trong cùng thư mục.

## Góp sức
Báo lỗi, sửa bản dịch hay gửi mã đều quý. Cách làm, và cách tự dựng gói cài, ở `CONTRIBUTING.md`.

## Giấy phép
Tác giả: Tien Nguyen. Mã nguồn: **FSL-1.1-ALv2** (Functional Source License), toàn văn ở tệp `LICENSE`. Tóm tắt, không thay cho toàn văn:

- **Được:** dùng miễn phí ở nhà và trong nội bộ công ty, sửa, chia sẻ lại miễn phí kèm giấy phép này, nhận tiền công cài đặt hay hỗ trợ cho người dùng.
- **Không được:** bán lại, hoặc đưa vào sản phẩm hay dịch vụ thương mại có chức năng tương tự.
- Mỗi phiên bản tự chuyển sang Apache-2.0 sau hai năm kể từ ngày phát hành.
- Muốn dùng vào việc ngoài phạm vi trên: liên hệ tác giả qua GitHub.

Các thành phần của bên khác (danh sách ở `vendor/README.md`) giữ giấy phép riêng của chúng, xem thư mục `licenses`. Không liên kết với Synology Inc.
