# M2 — Game Mode, thêm game thủ công, Ubisoft + Battle.net

Ba phần: (A) Game Mode, (B) game thủ công, (C) quét thêm Ubisoft Connect + Battle.net.
Nguyên tắc như M1: mọi lỗi Win32 ⇒ log + bỏ qua mục đó; mọi thay đổi hệ thống đều có điểm khôi phục ghi đĩa
trước khi thay đổi; chỉ dùng API có tài liệu (không NtSuspendProcess, không API undocumented mới).

## A. Game Mode

Khi game đầu tiên bắt đầu ⇒ vào Game Mode; game cuối cùng tắt ⇒ thoát, trả mọi thứ về như cũ.

### Model (core, `gamemode.rs`)
```rust
pub enum HdrChoice { Keep, On, Off }                          // serde lowercase
pub struct GameModeConfig {                                   // file game-mode.json
    pub enabled: bool,                // mặc định false (người dùng tự bật)
    pub power_plan: Option<String>,   // GUID scheme; None = giữ nguyên
    pub hdr: HdrChoice,               // mặc định Keep
    pub hdr_displays: Vec<String>,    // id màn hình; rỗng = mọi màn hỗ trợ HDR
    pub close_apps: Vec<String>,      // tên exe lowercase, đóng nhẹ nhàng (WM_CLOSE)
    pub reopen_closed: bool,          // mặc định true: thoát game mở lại app đã đóng
    pub throttle_apps: Vec<String>,   // tên exe: hạ ưu tiên + EcoQoS khi đang chơi
}
pub enum GameModeOverride { Default, On, Off }               // thêm vào GameMeta.game_mode (serde default)
pub struct PowerPlan { pub guid: String, pub name: String, pub active: bool }
pub struct Display { pub id: String, pub name: String, pub hdr_supported: bool, pub hdr_on: bool }
pub struct SysProc { pub pid: u32, pub exe: PathBuf, pub exe_name: String /*lowercase*/, pub has_window: bool }
pub struct SysState { pub power_plans: Vec<PowerPlan>, pub displays: Vec<Display>, pub processes: Vec<SysProc> }
pub enum SysAction {
    SetPowerPlan(String), SetHdr { display_id: String, on: bool },
    CloseApp { pid: u32 },                 // WM_CLOSE tới cửa sổ top-level của pid, không kill
    Throttle { pid: u32, on: bool },       // on: BELOW_NORMAL + EcoQoS; off: NORMAL + để hệ thống quyết
    Launch { exe: PathBuf },               // mở lại app đã đóng
}
pub trait SystemBackend: Send {
    fn state(&mut self) -> Result<SysState, SysError>;
    fn apply(&mut self, action: &SysAction) -> Result<(), SysError>;
}
pub struct GameModeRestore {                                  // serde → game-mode-restore.json
    pub power_plan: Option<String>, pub hdr: Vec<(String, bool)>,
    pub closed: Vec<PathBuf>,       // exe đã đóng (để mở lại), khử trùng
    pub throttled: Vec<u32>,
}
```
`Platform` thêm `fn system(&self) -> Box<dyn SystemBackend>` (mặc định trả backend rỗng không làm gì).

### Engine thuần `GameModeEngine`
- `enter(&cfg, &SysState) -> Vec<SysAction>`: chụp restore (chỉ phần sẽ đổi), power plan khác hiện tại ⇒ SetPowerPlan;
  HDR On/Off cho màn hỗ trợ trong danh sách mà trạng thái khác ⇒ SetHdr; CloseApp cho mọi pid thuộc close_apps có
  cửa sổ (`has_window`), ghi exe vào `closed` (chỉ khi reopen_closed); Throttle on cho pid thuộc throttle_apps.
- `reconcile(&cfg, &SysState) -> Vec<SysAction>`: mỗi poll khi đang trong Game Mode: throttle pid mới xuất hiện của
  throttle_apps (Chrome sinh tiến trình liên tục). KHÔNG đóng lại app người dùng tự mở trong lúc chơi.
- `exit(&SysState) -> Vec<SysAction>`: trả power plan, HDR; Throttle off cho pid còn sống trong `throttled`;
  Launch từng exe trong `closed` nếu exe đó hiện không chạy và file còn tồn tại.
- `recover(restore, &SysState)` (khởi động sau khi crash): như exit nhưng KHÔNG Launch (tránh bật app bất ngờ).
- Danh sách cấm (không bao giờ đóng/throttle, kể cả người dùng thêm vào; UI báo lý do): system, smss, csrss,
  wininit, winlogon, services, lsass, svchost, dwm, explorer, sihost, ctfmon, fontdrvhost, audiodg, respawn,
  steam, steamwebhelper, epicgameslauncher, galaxyclient, galaxyclienthelper, upc, uplaywebcore, battle.net, agent,
  easyanticheat, easyanticheat_eos, beservice, vgc, vgtray, faceit, faceitservice, nvcontainer, nvidia app,
  radeonsoftware — cộng **exe của chính game đang chạy và mọi tiến trình trong install_dir của nó**.
  Hàm `pub fn blocked_reason(exe_name) -> Option<&'static str>`.
- Có game nào bật Game Mode? `game_mode_wanted(cfg, meta) = match meta.game_mode { On ⇒ true, Off ⇒ false,
  Default ⇒ cfg.enabled }`. Vào khi có ≥1 game đang chạy mà wanted; thoát khi không còn.
- Thứ tự với audio profile: Game Mode trước, audio sau (cùng poll).
- Lệnh thủ công `ServiceCommand::GameModeTry(bool)` (nút "Thử ngay" trong UI): vào/thoát bất kể game.
  Game thật bắt đầu khi đang thử ⇒ coi như đã ở trong Game Mode, thoát theo game.
- Restore ghi đĩa TRƯỚC khi apply action đầu tiên; thoát xong xoá file.
- ServiceEvent thêm `GameMode { active: bool, manual: bool }`, `System(SysState)` (gửi khi UI xin `RefreshSystem` và
  khi vào/thoát; processes rút gọn chỉ còn tiến trình có cửa sổ, khử trùng theo exe_name, để UI chọn app).
  Lệnh thêm: `SetGameMode(GameModeConfig)`, `RefreshSystem`, `GameModeTry(bool)`.

### Windows (`respawn-win/src/system.rs`)
- Power plan: `PowerEnumerate(ACCESS_SCHEME)` + `PowerReadFriendlyName`, `PowerGetActiveScheme` (LocalFree kết quả),
  `PowerSetActiveScheme`. Không đụng overlay "power mode" của Win 11.
- HDR: `QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)` → mỗi target: tên qua `DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME`,
  trạng thái qua `GET_ADVANCED_COLOR_INFO` (supported/enabled), đổi qua `SET_ADVANCED_COLOR_STATE`.
  id màn = `"<adapter LUID hex>:<target id>"` + tên monitor để khớp lại khi LUID đổi sau reboot (khớp theo tên nếu id
  không còn).
- Tiến trình: ToolHelp32 như M1 + `EnumWindows` (IsWindowVisible, không owner, có tiêu đề) để biết has_window.
- CloseApp: `PostMessageW(WM_CLOSE)` tới mọi cửa sổ top-level hiển thị của pid. Không TerminateProcess.
- Throttle: `OpenProcess(PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION)`, `SetPriorityClass`,
  `SetProcessInformation(ProcessPowerThrottling, ...)`. Không mở được (tiến trình admin/bảo vệ) ⇒ bỏ qua.
- Launch: `ShellExecuteW(open, exe, cwd = thư mục chứa exe)`.

### UI
- Rail thêm trang **Game Mode** (icon `gauge` hoặc `zap`): công tắc chính, trạng thái (đang bật / đang thử),
  nút "Try now"/"Stop", power plan (dropdown: Keep current + danh sách plan), HDR (segmented Keep/On/Off + chọn màn khi
  có >1 màn hỗ trợ; không màn nào hỗ trợ ⇒ ẩn + ghi chú), Close apps (danh sách + thêm từ app đang mở có cửa sổ hoặc
  gõ exe; mục bị cấm hiện lý do và không thêm được) + "Reopen after playing", Throttle apps (tương tự).
  Ghi chú: "Apps are closed politely. Unsaved work may prompt before closing."
- Panel chi tiết game: hàng Game Mode segmented Default/On/Off.
- Title bar banner: khi Game Mode đang bật thêm chấm/nhãn "Game Mode".
- Mock: 3 plan (Balanced active, High performance, Power saver), 2 màn (ASUS VG27AQ HDR supported off, Hongxia 480Hz
  không hỗ trợ), tiến trình có cửa sổ: chrome, discord, spotify, obs64, onedrive.

## B. Game thủ công
- Store: `manual-games.json` (`Vec<Game>`), service gộp như hiện tại.
- Nút "+ Add game" ở header Library → hộp chọn file (`prompt_for_paths`, chỉ file, một file). Nhận `.exe` (và `.lnk`?
  không — chỉ .exe; sai đuôi ⇒ toast). Game { id: manual:<FNV hash đường dẫn lowercase>, title: Windows ⇒ FileDescription
  từ version info (`GetFileVersionInfoW` + `VerQueryValueW` `\StringFileInfo\<lang>\FileDescription`), rỗng ⇒ tên thư
  mục cha nếu tên exe chung chung (game.exe, launcher.exe, start.exe, win64-shipping...) hoặc tên file bỏ đuôi;
  install_dir = thư mục chứa exe; Launch::Exe }. Trùng id ⇒ chỉ chọn game đó.
- Panel chi tiết: đổi tên (custom_title, áp mọi nguồn), với game thủ công thêm "Remove from library" (2 bước xác nhận).

## C. Ubisoft Connect + Battle.net
(Chi tiết định dạng điền theo kết quả tra cứu Playnite, xem mục "Nguồn" bên dưới.)
- `Source` thêm `Ubisoft`, `Battlenet` (serde lowercase, label "Ubisoft", "Battle.net"), id `ubisoft:<id>`, `battlenet:<productId>`.
- Parser thuần trong core, backend Windows đọc registry điền vào; chip lọc nguồn chỉ hiện nguồn có ≥1 game.

## Định nghĩa xong
- Test core: engine Game Mode (enter chỉ đổi phần khác, exit trả đúng, reconcile throttle pid mới không đóng lại app,
  danh sách cấm + game đang chạy, recover không Launch, override per game, thử thủ công rồi game bắt đầu/kết thúc),
  service tích hợp với Mock, store manual games, parser Ubisoft/Battle.net.
- Cross-check + clippy target windows (app cần `PATH=/opt/homebrew/opt/llvm/bin:$PATH`), test/clippy/fmt Mac sạch.
- Ảnh chụp Mac: trang Game Mode (en + vi), panel chi tiết có Game Mode, hộp thêm game (nếu chụp được).
- Probe in thêm: power plans, displays + HDR, cửa sổ top-level theo exe (đếm), registry Ubisoft/Battle.net thô.

## Nguồn (tra cứu 2026-12-08, Playnite PlayniteExtensions — MIT, Copyright (c) 2020 Josef Nemec)

Bản source đã tải: `/private/tmp/claude-501/s/595562617064/scratchpad/pe/{UplayLibrary.cs,Uplay.cs,BattleNetGames.cs,BattleNetLibrary.cs,BattleNetGameController.cs}`.

- **Ubisoft**: registry `HKLM\SOFTWARE\ubisoft\Launcher\Installs\<gameId>` (view 32-bit trước, không có thì 64-bit; tức
  `SOFTWARE\WOW6432Node\ubisoft\...` trên máy 64-bit), value `InstallDir` (đổi `/` → `\`), bỏ nếu thư mục không tồn tại.
  Tên = tên thư mục cuối của InstallDir. Launch = `Uri("uplay://launch/<gameId>")`. Core: `UbisoftEntry { id, install_dir }`
  → `ubisoft_to_game`. Bìa: không có.
- **Battle.net**: bảng sản phẩm hardcode (chép từ BattleNetGames.cs các mục Type Default: ProductId, InternalId, Name;
  ghi nguồn MIT trong comment). Duyệt Uninstall entries: lấy `--uid=(...)` từ UninstallString chứa "Battle.net"
  (tự parse, không regex crate), khớp `uid.starts_with(InternalId)` không phân biệt hoa thường; bỏ DisplayName kết thúc
  "Test"/"Beta"; InstallLocation phải tồn tại. Launch = `Exe { path: <Battle.net client>, args: ["--exec=launch <ProductId>"] }`
  — client path = InstallLocation của entry Uninstall có DisplayName "Battle.net" + `Battle.net.exe` (Windows backend
  điền vào `BattlenetEntry`/tham số). Không có client ⇒ bỏ game + warning. Mục Classic bỏ qua ở M2.
  Core: `UninstallEntry { key_name, display_name, publisher, install_location, uninstall_string }` dùng chung cho GOG
  (đổi GogUninstallEntry thành alias/convert, giữ test cũ chạy).
- **HDR**: windows-rs 0.62 có `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO` / `DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE`
  (Win32_Devices_Display), không có API HDR_STATE mới của 24H2. Bit (theo wingdi.h): GET `_bitfield` bit0
  advancedColorSupported, bit1 advancedColorEnabled, bit2 wideColorEnforced, bit3 advancedColorForceDisabled; SET bit0
  enableAdvancedColor. Coi là **thử nghiệm**: UI ghi "Experimental", probe in raw bitfield. Supported = bit0 && !bit2.
- **Power**: `windows::Win32::System::Power` (feature Win32_System_Power): PowerEnumerate(ACCESS_SCHEME), PowerReadFriendlyName,
  PowerGetActiveScheme (LocalFree), PowerSetActiveScheme(None, &guid). Tài liệu không nói có cần admin ⇒ lỗi thì warning.
- **Throttle**: Win32_System_Threading: SetPriorityClass(BELOW_NORMAL_PRIORITY_CLASS / NORMAL), SetProcessInformation(
  ProcessPowerThrottling, PROCESS_POWER_THROTTLING_STATE{Version 1, ControlMask EXECUTION_SPEED, StateMask EXECUTION_SPEED})
  để bật EcoQoS; khôi phục = ControlMask 0, StateMask 0 (hệ thống tự quyết). Cần PROCESS_SET_INFORMATION.
- **File picker**: `cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt })`
  → oneshot receiver; không có lọc đuôi ⇒ tự kiểm `.exe`.
