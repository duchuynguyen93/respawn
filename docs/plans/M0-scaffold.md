# M0 — Workspace, core, giao diện chạy với MockPlatform

Repo: `/Users/duchuynguyen93/Code/Personal/respawn`. Dự án anh em cùng stack để tham khảo (đọc, không sửa):
- `/Users/duchuynguyen93/Code/Personal/veneer` — workspace, `Cargo.lock`, `rust-toolchain.toml`, `.cargo/`,
  CI `.github/workflows/build.yml`, app GPUI: `crates/veneer-app/src/{main.rs,assets.rs,theme.rs,i18n.rs,logging.rs,app.rs,ui/*}`,
  `crates/veneer-core/src/{store.rs,worker.rs}`, mục "Kết quả" cuối `docs/plans/M0-scaffold.md` (API gpui-kit đã dùng được).
- `/Users/duchuynguyen93/Code/Personal/aurum` — lưới bìa album + nạp ảnh bìa: `crates/aurum-app/src/ui/albums.rs`,
  `crates/aurum-app/src/state/cover_cache.rs`, `crates/aurum-app/src/ui/slider.rs`.

## Quyết định kỹ thuật (không đổi)

- Chép `rust-toolchain.toml`, profile trong `Cargo.toml` workspace, và **`Cargo.lock` của Veneer làm điểm xuất phát**
  để gpui-pre đúng 0.3.12 như Veneer. `gpui-kit = "0.9"`, dùng `gpui_kit::*`, không khai báo gpui riêng.
- Build local luôn với `CARGO_TARGET_DIR=/Users/duchuynguyen93/Code/Personal/veneer/target` (ổ đĩa còn ít, dùng
  chung artifact). KHÔNG đặt target-dir này trong `.cargo/config.toml` (CI không có thư mục đó).
- Workspace resolver 3, edition 2024, MIT, authors `duchuynguyen93`. Code + comment tiếng Anh.
- Crate: `respawn-core`, `respawn-win` (M0: lib rỗng + doc comment "Windows platform, M1"), `respawn-probe`
  (M0: bin in "M1"), `respawn-app` (bin `respawn`).

## respawn-core

Deps: serde (derive), serde_json, thiserror, dirs, log. Dev: tempfile.

### `vdf.rs` — Valve KeyValues dạng text
`pub enum Vdf { Str(String), Map(Vec<(String, Vdf)>) }`, `pub fn parse(text: &str) -> Result<Vdf, VdfError>`.
Hỗ trợ: chuỗi trong ngoặc kép với escape `\\` `\"` `\n` `\t`, token không ngoặc, `{ }` lồng nhau, comment `//`,
BOM, CRLF. `Vdf::get(&self, key) -> Option<&Vdf>` không phân biệt hoa thường; `as_str()`; `entries()`.
Test: file thật kiểu libraryfolders/appmanifest, escape đường dẫn Windows `"C:\\Program Files (x86)\\Steam"`.

### `model.rs`
```rust
pub enum Source { Steam, Epic, Gog, Manual }               // serde lowercase
pub struct GameId(pub String);                              // "steam:1245620", "epic:<AppName>", "gog:<id>", "manual:<hash>"
pub enum Launch { Uri(String), Exe { path: PathBuf, args: Vec<String>, cwd: Option<PathBuf> } }
pub struct Cover { pub local: Option<PathBuf>, pub remote: Option<String> }
pub struct Game {
    pub id: GameId, pub source: Source, pub title: String,
    pub install_dir: Option<PathBuf>, pub exe: Option<PathBuf>,
    pub launch: Launch, pub cover: Cover, pub size_bytes: Option<u64>,
}
pub struct GameMeta { pub favorite: bool, pub hidden: bool, pub custom_title: Option<String>,
                      pub audio_profile: Option<String> }  // id profile gắn với game
```
Mọi struct `Clone, Debug, PartialEq, Serialize, Deserialize`.

### `scan/` — parser thuần, nhận dữ liệu/đường dẫn, không đọc registry
- `steam.rs`:
  - `parse_library_folders(text) -> Vec<PathBuf>` (định dạng mới: root `libraryfolders` → `"0" { "path" ... }`;
    định dạng cũ: giá trị số → đường dẫn trực tiếp). Đường dẫn bỏ escape.
  - `parse_app_manifest(text, library: &Path) -> Option<Game>`: `AppState` → appid, name, installdir, StateFlags,
    SizeOnDisk. Bỏ nếu `StateFlags & 4 == 0` (chưa cài xong), appid 228980 (Steamworks Redistributables), hoặc tên
    bắt đầu "Steamworks Common", "Proton ", "Steam Linux Runtime". install_dir = `library/steamapps/common/<installdir>`.
    Launch = `Uri("steam://rungameid/<appid>")`. Cover.remote = `https://shared.steamstatic.com/store_item_assets/steam/apps/<appid>/library_600x900.jpg`
    (đã kiểm HTTP 200).
  - `find_local_cover(steam_root, appid) -> Option<PathBuf>`: thử theo thứ tự `appcache/librarycache/<appid>_library_600x900.jpg`,
    `appcache/librarycache/<appid>/library_600x900.jpg`, rồi tìm file `library_600x900.jpg` trong thư mục con độ sâu ≤2
    của `appcache/librarycache/<appid>/`.
  - `scan_steam(steam_root: &Path) -> ScanOutcome`: đọc `steam_root/steamapps/libraryfolders.vdf` (thiếu ⇒ chỉ dùng
    steam_root làm library), mỗi library đọc `steamapps/appmanifest_*.acf`. Lỗi từng file ⇒ ghi vào `warnings`, bỏ qua.
- `epic.rs`: `parse_epic_item(json) -> Option<Game>`: DisplayName, InstallLocation, LaunchExecutable, AppName,
  CatalogNamespace, CatalogItemId, InstallSize. Bỏ nếu `bIsIncompleteInstall == true`, nếu `AppCategories` có mà không
  chứa "games", nếu `MainGameAppName` khác `AppName` (DLC). Launch = `Uri("com.epicgames.launcher://apps/<ns>%3A<itemId>%3A<AppName>?action=launch&silent=true")`.
  exe = InstallLocation/LaunchExecutable. Cover none (M1 xử lý). `scan_epic(manifest_dir) -> ScanOutcome` đọc `*.item`.
- `gog.rs` (đổi sau tra cứu Playnite GogLibrary): `GogUninstallEntry { key_name, publisher, install_location, display_name }`
  do backend đọc từ ...\Uninstall; hợp lệ khi key_name `^(\d+)_is1$`, publisher "GOG.com", không "GOGPACK".
  `parse_goggame_info(json, install_dir)` đọc `goggame-<id>.info` (gameId, rootGameId, name, playTasks isPrimary FileTask);
  bỏ DLC (rootGameId khác gameId). Launch = Exe. `scan_gog(&[GogUninstallEntry])`.
- Epic lọc theo Playnite: addons không launchable, plugins, CompatibleApps "UE_", TechnicalType "plugins/engine".
- Steam: `steamapps/libraryfolders.vdf`, thiếu thì `config/libraryfolders.vdf`.
- `pub struct ScanOutcome { pub games: Vec<Game>, pub warnings: Vec<String> }`.
- (Chi tiết định dạng sẽ được orchestrator chỉnh lại theo kết quả tra cứu; parser phải khoan dung: thiếu field ⇒ bỏ
  game đó, không panic.)

### `library.rs`
`pub struct Library { games: Vec<Game>, meta: HashMap<GameId, GameMeta> }`, `merge(scans: Vec<ScanOutcome>, manual: Vec<Game>)`
khử trùng theo id (bản sau thắng), `visible(filter: &Filter, sort: Sort, stats: &PlayStats) -> Vec<&Game>`.
`Filter { source: Option<Source>, favorites_only: bool, query: String (không dấu, không hoa thường — tự viết bỏ dấu
tiếng Việt cơ bản), show_hidden: bool }`. `Sort { Recent, Title, Playtime }` (Recent: last_played giảm dần, chưa chơi
xuống cuối theo tên). `display_title(&Game)` dùng custom_title nếu có.

### `playtime.rs`
`Session { game: GameId, start: u64, end: u64 }` (unix giây). `PlayStats::from_sessions(&[Session])` →
`total(id)`, `last_played(id)`, `daily(id, today_local_day: i64, days: usize) -> Vec<u64>` (giây theo ngày; tham số
ngày tính bằng `unix / 86400` sau khi cộng offset múi giờ truyền vào — không thêm crate chrono).
`format_duration(secs) -> String` ("128h 40m", "42m", "<1m").

### `watch.rs` — state machine đếm giờ (thuần)
`ProcInfo { pid: u32, exe: PathBuf }`. `Tracker::new(debounce_polls: u32 = 2, min_session_secs: u64 = 30)`.
`tracker.feed(now: u64, procs: &[ProcInfo], games: &[Game]) -> Vec<WatchEvent>`.
`WatchEvent::{ Started { game, pid }, Stopped { game, session: Option<Session> } }` (session None nếu < min).
Khớp: so sánh đường dẫn không phân biệt hoa thường, chuẩn hoá `/` và `\`: exe == game.exe, hoặc exe nằm trong
install_dir (theo component, không theo tiền tố chuỗi: `C:\Games\Foo` không khớp `C:\Games\FooBar\x.exe`).
Bỏ qua exe tên (không hoa thường) thuộc danh sách phụ trợ: `unitycrashhandler64.exe, unitycrashhandler32.exe,
crashreportclient.exe, easyanticheat.exe, easyanticheat_eos.exe, beservice.exe, unins000.exe, vc_redist.x64.exe,
vc_redist.x86.exe, dxsetup.exe, ue4prereqsetup_x64.exe, crashpad_handler.exe`.
Dừng khi `debounce_polls` lần quét liền không còn tiến trình khớp. Nhiều game chạy cùng lúc được.
Cũng có `ProcessTrigger`: `Tracker` báo thêm `AppStarted{exe_name}` / `AppStopped{exe_name}` cho tập tên exe được đăng ký
(`tracker.watch_exe_names(HashSet<String>)`) để profile âm thanh bắt theo app bất kỳ.

### `audio.rs` — model + engine thuần
```rust
pub enum Flow { Render, Capture }
pub struct AudioDevice { pub id: String, pub name: String, pub flow: Flow, pub is_default: bool }
pub struct AudioSession { pub pid: u32, pub exe_name: String /* lowercase */, pub display_name: String,
                          pub device_id: String, pub volume: f32, pub muted: bool }
pub struct AudioState { pub devices: Vec<AudioDevice>, pub sessions: Vec<AudioSession> }
pub enum Trigger { Game(GameId), Exe(String /* lowercase file name */) }
pub struct AppVolume { pub exe_name: String, pub volume: f32 /* 0..=1 */, pub muted: Option<bool> }
pub struct AudioProfile { pub id: String, pub name: String, pub enabled: bool, pub trigger: Trigger,
                          pub output: Option<String>, pub input: Option<String>,   // device id; None = giữ nguyên
                          pub volumes: Vec<AppVolume>, pub restore_on_exit: bool }
pub enum AudioAction { SetDefault { device_id: String, flow: Flow },
                       SetAppVolume { exe_name: String, volume: f32 }, SetAppMute { exe_name: String, muted: bool } }
pub trait AudioBackend: Send {
    fn state(&mut self) -> Result<AudioState, AudioError>;
    fn apply(&mut self, action: &AudioAction) -> Result<(), AudioError>;   // thiết bị không tồn tại ⇒ Err(NotFound), caller ghi log + bỏ qua
}
```
`ProfileEngine`:
- `activate(&mut self, profile_id, &AudioState, profiles) -> Vec<AudioAction>`; `deactivate(profile_id, &AudioState, profiles) -> Vec<AudioAction>`;
  `reconcile(&mut self, &AudioState, profiles) -> Vec<AudioAction>` gọi mỗi lần poll.
- Base: khi chuyển từ 0 → 1 profile hoạt động, chụp `RestorePoint { default_render, default_capture,
  app_volumes: HashMap<exe_name,(volume, muted)> }` từ state hiện tại. `RestorePoint` serde để app lưu ra
  `restore-point.json` (khởi động mà file còn ⇒ app đã chết giữa chừng ⇒ khôi phục rồi xoá).
- Đích = base phủ lần lượt các profile đang hoạt động theo thứ tự kích hoạt (cái sau thắng).
- Volume app: chỉ đặt cho session **lần đầu thấy** trong mỗi lần kích hoạt (ghi nhớ (profile, pid) đã đặt) để không
  đè lên chỉnh tay của người dùng khi đang chơi; app chưa có session lúc kích hoạt thì `reconcile` đặt khi session xuất hiện.
  Nếu volume app chưa có trong base lúc chụp mà sau đó mới có session, ghi giá trị trước khi đặt vào base.
- Khi profile cuối tắt và `restore_on_exit`: trả về thiết bị mặc định gốc + volume gốc của những app có trong base và
  còn session. Profile không restore ⇒ không trả về phần của nó.
- Profile `enabled == false` bỏ qua.
`MockAudio` (trong `mock.rs`) giữ AudioState trong bộ nhớ, `apply` sửa state.

### `platform.rs`
```rust
pub trait Platform: Send + Sync {
    fn name(&self) -> &'static str;
    fn scan(&self, settings: &Settings) -> Vec<ScanOutcome>;
    fn launch(&self, launch: &Launch) -> Result<(), PlatformError>;
    fn processes(&self) -> Vec<ProcInfo>;
    fn audio(&self) -> Box<dyn AudioBackend>;          // backend riêng cho thread gọi (Windows: COM theo thread)
    fn data_dir(&self) -> PathBuf;
}
```
`MockPlatform` (`mock.rs`): 24 game giả trộn Steam/Epic/GOG với tên game có thật phổ biến (Elden Ring, Counter-Strike 2,
Baldur's Gate 3, Cyberpunk 2077, Hades II, Fortnite, Rocket League, The Witcher 3, Stardew Valley, ...), không có ảnh
bìa (để test placeholder) trừ khi biến môi trường `RESPAWN_MOCK_COVERS=<thư mục>` chứa `<id-đổi-:-thành-_>.jpg`.
`launch` ghi log và thêm tiến trình giả của game đó vào danh sách `processes()` trong 90 giây (để thử banner đang chơi).
Lịch sử giả: hàm `mock_sessions(now)` sinh 60 phiên trong 30 ngày qua, tất định.
Audio giả: thiết bị "HS80 RGB Wireless" (mặc định), "Speakers (Realtek(R) Audio)", "ASUS VG27AQ (NVIDIA High Definition Audio)",
mic "HS80 Microphone"; session discord.exe 0.62, chrome.exe 0.8, spotify.exe 0.5, steam.exe 1.0.

### `store.rs`
`Store { dir }`, `Store::default_dir()` = `dirs::config_dir()/Respawn`. File JSON, ghi tạm + rename, file hỏng ⇒ đổi
tên `.bak` và dùng mặc định (như Veneer):
- `settings.json`: `version, language: Option<String>, steam_root: Option<PathBuf>, poll_secs (2..=10, mặc định 3),
  close_to_tray: bool (true), start_with_windows: bool (false), sort, filter_source`.
- `library-meta.json`: `HashMap<GameId, GameMeta>`. `library-cache.json`: kết quả quét gần nhất (mở app hiện ngay).
- `profiles.json`: `Vec<AudioProfile>`. `restore-point.json`.
- `sessions.jsonl`: mỗi dòng một Session, append; đọc bỏ dòng hỏng.

### `service.rs` — vòng chạy nền (dùng chung app + test)
`Service::spawn(platform: Arc<dyn Platform>, store, ...) -> (ServiceHandle, Receiver<ServiceEvent>)` chạy một thread:
mỗi `poll_secs`: `processes()` → `Tracker.feed` → append session khi Stopped → kích hoạt/tắt profile theo trigger
(Game(id) hoặc Exe) → `reconcile` → `audio.apply` từng action (lỗi ⇒ log + `ServiceEvent::Warning`). Thread tự tạo
`platform.audio()` một lần. `ServiceHandle` gửi lệnh: `Rescan, Launch(GameId), SetProfiles(Vec<AudioProfile>),
SetGames(Vec<Game>), SetAppVolume{..}, SetDefaultDevice{..}, RefreshAudio, Shutdown` (Shutdown ⇒ deactivate mọi profile có restore).
`ServiceEvent`: `Library(Vec<ScanOutcome>), Audio(AudioState), Running(Vec<(GameId, u64 start)>), SessionRecorded(Session),
ProfileActive(Vec<String>), Warning(String)`. Kênh: `std::sync::mpsc` hoặc futures-channel như veneer worker — chọn cái
dễ nhận trong GPUI (xem `veneer-core/src/worker.rs` và cách app.rs nhận).

### Test bắt buộc (`cargo test -p respawn-core`)
VDF (lồng, escape, comment, BOM); libraryfolders mới + cũ; appmanifest (đủ, chưa cài xong, redistributable);
local cover 3 kiểu bố trí (tempdir); scan_steam với cây thư mục tạm 2 library; epic item (game, DLC, incomplete,
thiếu field); gog DLC; Tracker (start, debounce, min session, khớp theo component không theo tiền tố, nhiều game, exe
phụ trợ); ProfileEngine (activate đổi device + volume, session đến muộn, không đè chỉnh tay, hai profile chồng nhau rồi
tắt từng cái, restore đúng base, disabled, RestorePoint serde khứ hồi); Library filter/sort/bỏ dấu; PlayStats daily;
Store khứ hồi + file hỏng; Service với MockPlatform: launch ⇒ Running ⇒ (tua thời gian bằng tham số clock giả) ⇒ SessionRecorded.
Service cần nhận clock dạng `Arc<dyn Fn() -> u64>` + poll interval để test chạy nhanh.

## respawn-app

Deps: respawn-core, respawn-win (chưa dùng ở M0), gpui-kit, log, env_logger, dirs, sys-locale, toml, image (png, jpeg).
Chép từ Veneer có chỉnh: `assets.rs`, `logging.rs`, `i18n.rs` (+ `locales/en.toml`, `vi.toml`, test cùng bộ key),
`theme.rs` theo token `docs/DESIGN.md`, title bar tự vẽ, cửa sổ 1360x860 min 1100x720, font Inter (+ JetBrains Mono nếu có).

Màn hình theo `docs/DESIGN.md`: rail (Library / Audio / Settings + RECENT 3 game), Library (chip nguồn có số đếm,
★ yêu thích, sort segmented, lưới bìa responsive, tìm kiếm ở title bar lọc ngay), panel chi tiết (bìa lớn, Play,
tổng giờ, lần chơi cuối, cột 14 ngày, chọn audio profile gắn với game, ★, ẩn), banner đang chơi trên title bar có đồng
hồ chạy, Audio (pill thiết bị ra, mixer slider từng session + mute, danh sách profile có switch, editor profile),
Settings (ngôn ngữ, Steam folder hiển thị, Rescan, poll secs, Close to tray + Start with Windows hiện nhưng ghi
"Windows only", Open data folder, phiên bản).

Ảnh bìa: nạp từ file local (Cover.local) trên background executor, decode + thu về 312x468 (2x thẻ) bằng `image`,
cache theo id, đưa vào `img(ImageSource::Image(Arc<Image>))` như Veneer/Aurum (nhớ `.rounded()` trên chính `img`).
Không có ảnh ⇒ placeholder tất định như DESIGN. M0 không tải mạng.

Nền tảng: `cfg(windows)` vẫn dùng MockPlatform ở M0. Service chạy nền như mô tả, UI nhận ServiceEvent.
Biến môi trường debug `RESPAWN_DEMO="page:audio"`, `"select:3"`, `"lang:vi"`, `"launch:0"` (kết hợp bằng dấu phẩy)
để chụp màn hình tự động.

## CI + repo
`.github/workflows/build.yml` như Veneer: macOS `cargo test --workspace` + `cargo build -p respawn-app`; Windows
`cargo test --workspace` + `cargo build -p respawn-app -p respawn-probe --release` + upload `respawn.exe`,
`respawn-probe.exe` 7 ngày. `.gitignore` (target/, .DS_Store, *.log), LICENSE MIT, README tiếng Anh ngắn.
Commit local được; KHÔNG tạo repo GitHub, KHÔNG push.

## Định nghĩa xong
- `cargo test --workspace` xanh; `cargo clippy --workspace --all-targets -- -D warnings` sạch; `cargo tree -i gpui-pre` một bản.
- `cargo check -p respawn-core -p respawn-win --target x86_64-pc-windows-msvc` qua (cài target bằng rustup nếu thiếu).
- `cargo run -p respawn-app` mở cửa sổ. Chụp từng màn (Library, Library + chọn game, đang chơi, Audio, Audio editor,
  Settings, tiếng Việt) bằng `screencapture -l <windowId>` vào `/private/tmp/claude-501/s/595562617064/scratchpad/respawn/`
  và TỰ ĐỌC ảnh: chữ hiện, bìa placeholder đẹp, lưới không vỡ, tiếng Việt có dấu đúng.
- Ghi mục "Kết quả" cuối file này: API dùng được, chỗ lệch plan, việc chưa làm.

## Kết quả (respawn-app, giao diện GPUI)

Kiểm chứng: macOS, `cargo test --workspace` xanh (app 9 test: i18n 4, covers 5), clippy `--all-targets -D warnings` và
`fmt --check` sạch. Ảnh chụp thật ở scratchpad: library, library-selected, playing, audio, audio-editor, settings,
library-vi, settings-vi, library-covers (bìa jpg thật qua `RESPAWN_MOCK_COVERS`).

### API dùng được
- Ảnh bìa: `RenderImage::new(vec![image::Frame])` (BGRA, đổi kênh tay) → `img(Arc<RenderImage>)` + `.rounded()` trên chính `img`;
  decode + `resize_to_fill(312, 468)` trên `background_executor`, LRU 160 (`covers.rs`).
- Gradient placeholder: `linear_gradient(angle, linear_color_stop(..), ..)` dùng được với `.bg()`.
- Ô nhập: `InputState::new(window, cx).placeholder(..)`, `Input::new(&state).appearance(false).bordered(false)`;
  `set_value` không phát `InputEvent` (không lo vòng lặp); `InputEvent::{Change, PressEnter, Blur}`.
- `Switch::disabled` qua trait `Disableable`; `uniform_list` cho lưới ảo hoá; `cx.on_app_quit` để `service.shutdown()`.
- Slider tự vẽ (`ui/widgets.rs::slider`): kéo thả định tuyến theo kiểu giá trị kéo nên mọi slider dùng chung `SliderDrag(key)`
  và so `key`; cell bounds tạo mới mỗi frame là đủ (handler luôn thuộc frame vừa vẽ).
- Phím tắt: `KeyBinding::new("cmd-k"/"ctrl-k", FocusSearch, None)`; chuỗi "secondary-k" KHÔNG hợp lệ (panic).
- Cửa sổ GPUI có thêm một cửa sổ phụ 500x500 trắng không tên; khi chụp phải chọn cửa sổ theo tên "Respawn".

### Lệch plan / tự quyết
- Nhận sự kiện service bằng vòng timer 100ms + `try_recv` (std mpsc không có waker; tránh thêm dependency làm đổi Cargo.lock);
  cùng vòng đó vẽ lại đồng hồ banner mỗi giây và tắt toast.
- Gắn audio profile vào game: lõi chỉ kích hoạt theo `Trigger`, nên chọn profile trong panel chi tiết đồng thời đặt
  `trigger = Game(id)` của profile, và `GameMeta::audio_profile` luôn được đồng bộ theo trigger (`sync_profile_meta`).
- Dropdown (profile, trigger game, thiết bị, thêm app) là danh sách mở tại chỗ tự vẽ, không dùng Select/Popover.
- Thêm so với plan (theo DESIGN): ô sửa thư mục Steam, "Copy diagnostics", hàng thiết bị vào (mic), "Unhide all" (game ẩn
  cần đường quay lại), phím ⌘K/Ctrl K.
- Seed dữ liệu mẫu khi thư mục dữ liệu mới: phiên chơi giả, 3 game yêu thích, 2 audio profile ("HS80 Game", "Stream Mode").
- `logging.rs` ghi `respawn.log` trong thư mục dữ liệu (Store của Respawn không có `log_path/cache_dir`).
- Bìa lớn trong panel chi tiết rộng 240 (không phải trọn 328) để vừa 860px mà ít phải cuộn.

### Chưa làm
- Kéo slider gửi `SetAppVolume` mỗi lần đổi (chưa throttle; backend COM thật nên xem lại ở M1); sự kiện `Audio` trả về có thể làm
  thumb giật nhẹ khi đang kéo.
- Close-to-tray / Start with Windows chỉ lưu cờ (disable trên Mac), chưa có tác dụng thật.
- Không tải bìa từ mạng (`Cover.remote`); chưa kiểm trên Windows (chỉ CI).
- Chưa có thanh cuộn hiển thị cho lưới; editor/detail chưa xử lý game đang bị lọc mất.
