# M1 — WinPlatform thật, probe, khay, tải bìa

Chỉ sửa `crates/respawn-win`, `crates/respawn-probe`, và phần nối trong `crates/respawn-app` (chọn platform, khay,
autostart, đóng = ẩn). API core xem `crates/respawn-core/src`. Mọi lỗi Win32/COM ⇒ log + bỏ qua mục đó, không panic,
không unwrap trên dữ liệu hệ thống.

## respawn-win

- `steam_root()`: registry `HKCU\Software\Valve\Steam` value `SteamPath` (fallback `HKLM\SOFTWARE\WOW6432Node\Valve\Steam`
  `InstallPath`); chuẩn hoá `/` → `\`, kiểm tồn tại. Settings.steam_root ghi đè nếu có.
- Epic: `%PROGRAMDATA%\Epic\EpicGamesLauncher\Data\Manifests` → `scan_epic`.
- GOG: đọc subkey của `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall`, `HKLM\SOFTWARE\WOW6432Node\...\Uninstall`,
  `HKCU\...\Uninstall` → `GogUninstallEntry` (Publisher, InstallLocation, DisplayName) → `scan_gog`.
- `processes()`: `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)` + `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` +
  `QueryFullProcessImageNameW`. OpenProcess lỗi (tiến trình bảo vệ, anti-cheat) ⇒ bỏ qua tiến trình đó. Đóng handle.
- `launch()`: `ShellExecuteW(open)` cho Uri; Exe có args + cwd. Kết quả ≤ 32 ⇒ Err.
- Audio (`audio.rs`), thread nào gọi `platform.audio()` thì backend đó `CoInitializeEx(COINIT_MULTITHREADED)` trên thread đó
  (đối tượng không `Send` thì tạo lười bên trong thread gọi `state/apply`, không giữ COM qua thread):
  - Thiết bị: `IMMDeviceEnumerator::EnumAudioEndpoints(eAll, DEVICE_STATE_ACTIVE)`, tên qua `PKEY_Device_FriendlyName`,
    mặc định qua `GetDefaultAudioEndpoint(flow, eConsole)`.
  - Session: với **mỗi** thiết bị render đang active: `Activate::<IAudioSessionManager2>` → `GetSessionEnumerator` →
    `IAudioSessionControl2` (`GetProcessId`, bỏ `IsSystemSoundsSession` == S_OK, bỏ pid 0) → `ISimpleAudioVolume`.
    exe_name từ pid (QueryFullProcessImageNameW, lowercase file name; lỗi ⇒ "pid-<n>"). display_name: `GetDisplayName`,
    rỗng ⇒ tên file bỏ `.exe`. GetProcessId lỗi/`AUDCLNT_S_NO_SINGLE_PROCESS` ⇒ bỏ session.
  - `SetAppVolume/SetAppMute`: đặt cho mọi session có exe_name khớp trên mọi thiết bị.
  - `SetDefault`: crate `com-policy-config` (MIT) — `IPolicyConfig::SetDefaultEndpoint(id, role)` cho cả `eConsole`,
    `eMultimedia`, `eCommunications`. Thiết bị không còn ⇒ `AudioError::NotFound`.
- Khay (`tray.rs`): thread riêng, cửa sổ message-only (`HWND_MESSAGE`), `Shell_NotifyIconW` icon lấy từ resource id 1 của
  exe (fallback IDI_APPLICATION), tooltip "Respawn" (+ "· Playing X" khi có game), chuột trái = Open, chuột phải = menu
  Open / Quit (`TrackPopupMenu`). Giao tiếp với app qua channel: `TrayEvent::{Open, Quit}`; app gửi `TrayCommand::{SetTooltip, Remove}`.
  Xử lý `TaskbarCreated` (explorer khởi động lại ⇒ thêm lại icon).
- Autostart: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` value `Respawn` = `"<exe>" --minimized`.
- Một bản chạy: named mutex `Local\Respawn.SingleInstance`; bản thứ hai gửi tín hiệu (ví dụ `FindWindow` cửa sổ message-only
  của khay + `PostMessage` WM_APP) để bản đầu hiện cửa sổ, rồi thoát.
- `set_dpi_awareness`, `attach_parent_console` chép từ veneer-win.
- Không Windows (`cfg(not(windows))`): mọi hàm trả rỗng / Err(Unsupported) để workspace vẫn build trên Mac.

## Bìa (core, cross-platform) — `covers.rs`
Thư mục cache `%LOCALAPPDATA%\Respawn\covers\<id an toàn>.jpg` (`dirs::cache_dir`). Có Cover.local ⇒ dùng luôn. Không có mà có
remote ⇒ tải bằng `ureq` (timeout 10s, tối đa 4 luồng, chỉ chấp nhận 200 + content-type image, lỗi 404 ghi file `.miss` để không
thử lại trong 7 ngày). Epic/GOG M1 chưa có bìa ⇒ placeholder. User-Agent chung "Respawn/<version>", không gửi thông tin cá nhân.

## respawn-app
- `cfg(windows)` dùng `WinPlatform`, còn lại MockPlatform. `--minimized` ⇒ không mở cửa sổ, chỉ khay.
- Đóng cửa sổ khi close_to_tray và khay chạy được ⇒ ẩn (đóng window GPUI, giữ app sống, Open thì mở lại window).
  Không có khay ⇒ thoát như cũ. Quit ⇒ Service Shutdown (khôi phục audio) rồi `cx.quit()`.
- Settings: Start with Windows + Close to tray hoạt động thật trên Windows.
- Khởi động: `restore-point.json` còn ⇒ khôi phục audio trước khi chạy Service.

## respawn-probe
Ghi `respawn-probe-<unix>.txt` cạnh exe + in ra console: phiên bản Windows, steam_root, nội dung thư mục
`appcache\librarycache` (50 mục đầu, để xác minh bố cục bìa), từng library + số appmanifest, game quét được từng nguồn +
warnings, file Epic manifest thô đầu tiên (đã che đường dẫn user), GOG entries, thiết bị âm thanh + mặc định, session âm thanh,
tiến trình khớp game đang chạy. `--set-default <id>` thử đổi thiết bị rồi đổi lại sau 3 giây.

## CI
Windows job thêm `cargo run -p respawn-probe --release` (upload txt), runner không có âm thanh ⇒ phần audio rỗng là bình thường.

## Định nghĩa xong
- `cargo check --workspace --target x86_64-pc-windows-msvc` (trừ app nếu GPUI không cross-check được — ghi rõ) + clippy target đó.
- Test core xanh trên Mac; app Mac vẫn chạy như M0.
- CI Windows xanh (orchestrator push).
