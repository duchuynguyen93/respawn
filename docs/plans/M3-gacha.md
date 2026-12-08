# M3 — Gacha (Genshin, Star Rail, ZZZ — server Global)

User chốt 2026-12-08: 3 game, Global, không nhập dữ liệu cũ (bắt đầu từ 6 tháng server còn giữ). Sẽ có game HoYo mới
(Petit Planet...) ⇒ mọi thứ theo **bảng cấu hình từng game** (`GachaGame`), thêm game = thêm một mục + bảng off-banner.

Nguồn tham chiếu: Starward (MIT, Copyright (c) 2023 Scighost), commit 234f917, bản sao ở
`/private/tmp/claude-501/s/595562617064/scratchpad/starward/` (đọc `src/Starward.Core/Gacha/**`,
`src/Starward/Features/Gacha/{GachaLogService.cs,GachaNoUp.cs,UIGF/*}`, `src/Starward.Core/GameRegistry.cs`).
Chép logic/bảng được (MIT), giữ comment ghi nguồn.

Nguyên tắc: chỉ đọc file cache webview + gọi API công khai của trang lịch sử gacha. Không đụng bộ nhớ/tiến trình game.
**authkey là bí mật**: không ghi log, không in ra probe (che `authkey=***`), không lưu đĩa ngoài file trạng thái đồng bộ
của Respawn (giữ trong bộ nhớ; đĩa chỉ lưu hash để biết key đã dùng chưa).

## Bảng game (core `gacha/games.rs`)
```rust
pub struct GachaGame {
    pub key: &'static str,            // "hk4e" | "hkrpg" | "nap"  (khớp UIGF)
    pub name: &'static str,           // "Genshin Impact", "Honkai: Star Rail", "Zenless Zone Zero"
    pub data_dir: &'static str,       // "GenshinImpact_Data" | "StarRail_Data" | "ZenlessZoneZero_Data"
    pub url_prefix: &'static str,     // gs.hoyoverse.com/.../e20190909gacha ... (GachaLogClient.cs:22/32/41)
    pub api: &'static str,            // endpoint global (GachaLogClient.cs:19/29/38)
    pub api_alt: &'static [(u32, &'static str)], // HSR 21/22 ⇒ getLdGachaLog
    pub type_param: &'static str,     // "gacha_type" | ZZZ "real_gacha_type"
    pub banners: &'static [Banner],   // { code, name_key, pity_group, hard_pity_5, soft_pity_5, has_5050 }
    pub registry: &'static [&'static str], // HKCU\Software\miHoYo\Genshin Impact ... (GameRegistry.cs)
    pub log_dir: &'static str,        // %USERPROFILE%\AppData\LocalLow\miHoYo\Genshin Impact ... (để dò Player.log)
    pub exe_names: &'static [&'static str], // GenshinImpact.exe, StarRail.exe, ZenlessZoneZero.exe
}
```
Banner: Genshin 100/200/301/302/500 (400 gộp vào nhóm 301 khi tính pity + export); HSR 1/2/11/12/21/22; ZZZ 1/2/3/5/102/103
(102 chung nhóm pity với 2, 103 với 3 — theo GachaNoUp.cs:460-461, 525-526). Hard pity: nhân vật 90, vũ khí Genshin 80,
light cone 80, W-Engine 80, Bangboo 80 (kiểm từng game với Starward; không có thì đánh dấu TODO và ghi trong báo cáo).

## Tìm thư mục game (theo thứ tự, lấy cái đầu tiên có `<install>\<data_dir>` tồn tại)
1. Game trong thư viện Respawn có exe_names khớp (Epic có Genshin/HSR/ZZZ; game thủ công).
2. HoYoPlay: registry Uninstall `HYP_1_0_global` + đọc cấu hình HoYoPlay nếu dễ (chỉ thử, không bắt buộc) — probe in thô.
3. Player.log / output_log.txt trong log_dir: tìm dòng chứa `<data_dir>` (ví dụ "Loading player data from
   C:/.../GenshinImpact_Data/data.unity3d") — tự viết parser, chịu cả `/` và `\`.
4. Người dùng tự chọn thư mục trong UI (lưu settings).
Dò lại mỗi lần mở trang Gacha và khi game thoát.

## Lấy URL
webCaches: duyệt `<install>\<data_dir>\webCaches\Cache\Cache_Data\data_2` và mọi `webCaches\<sub>\Cache\Cache_Data\data_2`,
chọn file sửa gần nhất. Đọc bytes, tìm vị trí **cuối cùng** của url_prefix (hoặc host api), lấy tới `\0` hoặc `"`
(GachaLogClient.cs:313-327). Không có ⇒ "Mở trang lịch sử gacha trong game rồi thử lại". Đọc file bằng share mode cho phép
game đang ghi (Windows: mở với FILE_SHARE_READ|WRITE|DELETE — dùng `std::fs::OpenOptions` + `share_mode` ext).

## Đồng bộ
- Query = toàn bộ phần sau `?` của URL cache, bỏ `#...`, rồi set/replace `gacha_type`(hoặc real_gacha_type)/`page`/`size=20`/
  `end_id` (GachaLogQuery.cs:27-37). Ghép với api (hoặc api_alt). Lấy UID: page=1,size=1,end_id=0 thử từng banner.
- Phân trang lùi: dừng khi trang < 20 mục hoặc gặp id ≤ id lớn nhất đã lưu cho (uid, banner) — kéo tăng dần.
- Giãn 300–500ms ngẫu nhiên giữa request (chậm hơn Starward một chút). retcode ≠ 0 ⇒ dừng banner đó, lưu những gì đã có;
  retcode -101 hoặc message chứa "authkey" ⇒ trạng thái "Key hết hạn" (retcode thật chưa xác minh: ghi raw retcode+message
  vào log, không kèm authkey). Không retry dồn dập: lỗi mạng ⇒ thử lại lần đồng bộ sau.
- HTTP: ureq như covers.rs (Windows native-tls), timeout 15s, User-Agent trình duyệt chung chung (không thông tin cá nhân).
- Chạy trên **thread riêng** (`GachaSync` worker), không chặn service. Mỗi game một hàng đợi; tối đa một lần đồng bộ/game cùng lúc.

## Lưu trữ
`<data>/gacha/<game>-<uid>.json`: `{ schema: 1, game, uid, timezone, lang, items: [ {id, gacha_type, item_id, name,
item_type, rank_type, time, gacha_id?} ] }` sắp theo id (chuỗi số → so sánh theo u64), khử trùng theo id, ghi tạm + rename.
`<data>/gacha/state.json`: theo game: install_dir đã dò, mtime + hash(authkey) lần cuối dùng, thời điểm đồng bộ thành công
cuối, lỗi cuối. Timezone theo chữ số đầu UID: 6 ⇒ -5, 7 ⇒ +1, còn lại +8 (GenshinGachaService.cs:143-149).

## Thống kê (core thuần, có test)
Theo (game, uid, nhóm pity): tổng lượt, số 5★/4★, **pity hiện tại** (lượt kể từ 5★ cuối), pity 4★ hiện tại, trung bình lượt/5★,
danh sách 5★ kèm số lượt để ra, **thắng/thua 50-50** cho banner có rate-up: 5★ là off-banner nếu item_id nằm trong bảng
off-banner của nhóm đó tại thời điểm `time` (chép bảng GachaNoUp.cs thành JSON nhúng `gacha_noup.json`, giữ nguồn);
5★ ngay sau một lần lệch ⇒ "guaranteed" (không tính vào tỉ lệ thắng 50-50). Tỉ lệ thắng = thắng / (thắng + thua).
Ghi chú: bảng off-banner phải cập nhật khi game thêm nhân vật thường mới ⇒ ghi trong README + có test kiểm bảng parse được.

## Tự động
- Mỗi poll service (đã có) kiểm mtime data_2 của từng game đã dò được; mtime đổi ⇒ đọc URL; hash authkey khác lần trước
  ⇒ đẩy việc đồng bộ. Cũng kích khi game (exe_names) vừa thoát.
- Nhắc: nếu game có trong máy mà lần đồng bộ thành công cuối > 30 ngày (hoặc chưa bao giờ) ⇒ banner trong trang Gacha +
  một thông báo khay mỗi 7 ngày tối đa: "Mở trang lịch sử gacha trong <game> để Respawn lưu lại trước khi server xoá (6 tháng)".
- Thông báo khay: thêm `TrayCommand::Notify { title, body }` (Shell_NotifyIconW NIF_INFO). Dùng lại cho M4.

## UI — trang **Gacha** trên rail (icon `sparkles` hoặc `dice-5`)
- Tab chọn game (chỉ game dò được hoặc có dữ liệu), chọn UID nếu >1.
- Hàng trạng thái: thư mục game (đổi được), lần đồng bộ cuối, nút "Sync now", trạng thái (đang đồng bộ banner X trang N /
  key hết hạn / không thấy URL + hướng dẫn).
- Thẻ mỗi banner: pity hiện tại to (mono) trên thanh tiến độ tới hard pity (vùng soft pity tô khác), 5★/4★, TB lượt/5★,
  thắng 50-50 % (nếu banner có), dải 5★ gần đây (tên + số lượt, màu theo thắng/lệch).
- Bảng lịch sử: lọc banner, sao (3/4/5), tìm tên; ảo hoá (uniform_list).
- Xuất UIGF v4 (nút Export → chọn thư mục qua prompt_for_paths directories:true → `respawn-uigf-<unix>.json`).
  Nhập UIGF để sau (user chưa cần).
- Mock trên Mac: 3 game với dữ liệu giả tất định (vài trăm lượt mỗi game) để chụp ảnh.

## Probe
In: từng game: registry thô, log_dir có Player.log không + dòng khớp (che user), install_dir dò được, webCaches các
data_2 + mtime, có thấy URL không (che authkey), host URL. `--gacha-sync <game>` chạy đồng bộ một lần, in số mục mỗi banner
(không in authkey).

## Định nghĩa xong
Test core: parser URL từ bytes data_2 giả (nhiều URL, chọn cuối, có `\0`/`"`), dựng query (replace tham số, giữ authkey),
dò Player.log, phân trang dừng đúng (client HTTP trừu tượng bằng trait để test), retcode lỗi, khử trùng/merge, thống kê pity +
50-50 + guaranteed + nhóm 400/102/103, timezone theo UID, xuất UIGF đúng schema (so với field bắt buộc). Clippy/fmt/cross-clippy
sạch. Ảnh Mac trang Gacha (en + vi). CI xanh. Chưa gọi API thật từ Mac (không có authkey) — ghi rõ.
