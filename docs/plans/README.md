# Respawn — lộ trình

Respawn (tên tạm): hub game cho Windows, Rust + gpui-kit. Gom thư viện game Steam/Epic/GOG về một lưới bìa,
bấm Play, tự đếm giờ chơi. Kèm **Audio**: profile âm thanh theo từng game/app (mở game X thì đổi thiết bị ra,
đặt âm lượng riêng từng app, thoát game thì trả về như cũ) và một mixer volume từng app.

Hai phần dùng chung một bộ theo dõi tiến trình nên ở chung một app (Audio là một trang), không tách 2 app.

Stack: giống Veneer (gpui-kit 0.9, gpui-pre 0.3.12 theo Cargo.lock của Veneer, toolchain 1.99.1, edition 2024,
resolver 3). Dev trên Mac với MockPlatform; Windows kiểm qua `cargo check --target x86_64-pc-windows-msvc`
(crate core + win) và CI (nếu có repo), cho tới khi user chạy trên PC.
Giao diện song ngữ en + vi (`locales/*.toml`, test cùng bộ key), mặc định theo ngôn ngữ hệ thống.

## Crate

- `respawn-core` (lib): model, parser VDF/ACF/manifest Epic, gộp thư viện, bộ đếm giờ (state machine thuần),
  engine profile âm thanh (thuần, tính action), lưu trữ JSON, trait `Platform` + `AudioBackend`, `MockPlatform`.
  Không phụ thuộc UI, không phụ thuộc Windows.
- `respawn-win` (lib): `WinPlatform` — registry (Steam/GOG), ProgramData (Epic), ToolHelp32 (tiến trình),
  ShellExecuteW (chạy game), Core Audio (thiết bị, session, volume, đổi thiết bị mặc định), icon khay.
- `respawn-probe` (bin): in ra file text mọi thứ quét được (game, thiết bị, session, tiến trình khớp) để user chạy
  trên PC gửi lại.
- `respawn-app` (bin `respawn`): GPUI.

## Chạy nền

Đếm giờ + profile âm thanh chỉ chạy khi tiến trình còn sống. GPUI không có tray, nên:
- M0 (Mac, mock): đóng cửa sổ = thoát.
- M1 (Windows): `respawn-win` tự làm icon khay bằng Win32 (`Shell_NotifyIconW` + cửa sổ ẩn trên thread riêng).
  Đóng cửa sổ = ẩn xuống khay, tiếp tục theo dõi; menu khay: Open, Quit. Tuỳ chọn "Start with Windows"
  (HKCU\...\Run, `--minimized`). Nếu khay lỗi thì quay về "đóng = thoát" và ghi log.

## Mốc

- **M0** — workspace, core đầy đủ + test (parser chạy với fixture), app GPUI chạy với MockPlatform: trang
  Library (lưới bìa, lọc, tìm, chi tiết, Play, giờ chơi), Audio (thiết bị, mixer, profile + editor), Settings.
  Banner "đang chơi". Chụp màn hình trên Mac.
- **M1** — `respawn-win` + `respawn-probe`: quét thật, chạy game, theo dõi tiến trình, Core Audio thật, khay,
  tự khởi động. Tải bìa Steam từ CDN về cache. → user chạy probe + app trên PC.
- **M2** — Game Mode: trước khi chơi tắt/tạm app nền theo danh sách, đổi power plan, (thử) bật HDR; thoát game
  trả lại. Thêm game thủ công (chọn exe), Battle.net/Ubisoft/EA qua registry Uninstall.
- **M3** — tab Captures (ảnh/clip NVIDIA/Steam theo game, cắt clip bằng ffmpeg), báo cáo frametime sau phiên
  (ETW/PresentMon), ghi phiên chơi vào note Obsidian "Game đã chơi".

## Rủi ro đã biết

- Đổi thiết bị mặc định dùng COM không công bố (`IPolicyConfig`, cách EarTrumpet/SoundSwitch làm). Thứ tự vtable
  sai là UB ⇒ lấy định nghĩa từ nguồn tham chiếu, không viết theo trí nhớ. Lỗi ⇒ bỏ qua mục đó, không panic.
- Đổi thiết bị ra riêng từng app (Settings > App volume and device preferences) dùng interface không công bố khác,
  thay đổi theo build Windows ⇒ KHÔNG làm ở M1.
- Định dạng file của Steam/Epic viết theo hiểu biết, chưa đối chiếu máy thật ⇒ parser khoan dung, probe đối chiếu.
- Runner CI không có thiết bị âm thanh ⇒ CI chỉ chứng minh compile.
