# M4 — HoYoLAB: ghi chú thời gian thực + tự điểm danh (Global, Genshin/HSR/ZZZ)

Chi tiết API + nguồn: `docs/plans/research-m4-m5.md`. Game nào hiện ở đây = game trong bảng `GachaGame` (M3) có
role trên tài khoản HoYoLAB; game HoYo mới ⇒ thêm vào bảng cấu hình `HoyolabGame` (act_id, base sign URL, note URLs,
game_biz, parser note).

## Đăng nhập (cookie)
- GPUI không có webview ⇒ user dán cookie. Trang Settings ▸ HoYoLAB: hướng dẫn từng bước (đăng nhập hoyolab.com bằng
  trình duyệt → F12 ▸ Application ▸ Cookies ▸ copy `ltoken_v2`, `ltuid_v2`, `ltmid_v2`, hoặc dán nguyên chuỗi Cookie
  header từ tab Network). Parser nhận cả hai dạng, chỉ giữ các khoá cần: ltoken_v2, ltuid_v2, ltmid_v2, cookie_token_v2,
  account_mid_v2, account_id_v2 (bỏ mọi khoá khác).
- Lưu: Windows DPAPI `CryptProtectData` (phạm vi user hiện tại) → `<data>/hoyolab.bin`. Không bao giờ ghi log/probe
  (che). Mac/mock: chỉ giữ trong bộ nhớ (không lưu). Nút "Sign out" xoá file.
- Sau khi dán: gọi getUserGameRolesByCookieToken cho từng game_biz (hk4e_global, hkrpg_global, nap_global) ⇒ danh sách
  role (uid, region, nickname, level). Lỗi 10001 ⇒ "Cookie hết hạn/không đúng".

## Ghi chú thời gian thực
- Endpoint: thử biến thể Starward (không DS) trước; retcode ≠ 0 kiểu thiếu chữ ký ⇒ thử biến thể genshin.py (DS overseas).
  Nhớ biến thể chạy được theo game (state). Header như research.
- Chu kỳ: 15 phút/game khi app chạy (jitter ±60s), ngay khi mở trang, và khi game vừa thoát (sau 60s). 10101/-500004
  ⇒ lùi 60 phút. 10102/10104 ⇒ hướng dẫn bật "Real-time notes" trong HoYoLAB Battle Chronicle.
- Model chung `Note { game, uid, stamina: (cur, max), full_at: Option<unix>, reserve: Option<(cur, max)>, daily: Option<(done,
  total)>, expeditions: Vec<(done: bool, remaining_secs)>, raw_ok_at }` + phần riêng từng game nếu dễ (Genshin: realm currency,
  transformer; HSR: weekly echo; ZZZ: video store/ engagement) — chỉ lấy khi field có, không bắt buộc.
- Thông báo khay (TrayCommand::Notify): khi stamina ≥ ngưỡng (mặc định: Genshin 180/200, HSR 220/240, ZZZ 220/240, chỉnh được
  theo game, hoặc tắt) — một lần mỗi lần vượt ngưỡng (reset khi tụt xuống dưới); tuỳ chọn: expedition xong hết; nhắc nhiệm
  vụ ngày chưa xong lúc 20:00 giờ máy (tắt mặc định). Tính `full_at` để hiện đồng hồ đếm ngược không cần gọi lại API.

## Tự điểm danh
- **Mặc định TẮT** (HoYoverse siết tool tự động); bật theo từng game, có ghi chú rủi ro.
- Mỗi ngày sau 00:05 UTC+8 (+ jitter 0–30 phút), hoặc khi app khởi động mà hôm nay (UTC+8) chưa điểm danh: GET /info ⇒ đã
  điểm danh thì thôi; chưa ⇒ POST /sign. -5003 ⇒ đã có. Geetest (retcode ∈ {10035, 5003?, 10041, 1034} hoặc data.gt_result.
  risk_code ≠ 0) ⇒ KHÔNG giải, báo "HoYoLAB cần xác minh — điểm danh tay hôm nay" + nút mở trang điểm danh trong trình duyệt
  (ShellExecute URL act.hoyolab.com). Kết quả lưu `<data>/hoyolab-state.json` (ngày, kết quả theo game); thông báo khay ngắn.
- Ghi chú: 5003 vừa là "geetest" trong constants vừa gần -5003; phân biệt dấu.

## Kiến trúc
- core `hoyolab/`: games.rs (bảng), cookie.rs (parse/lọc), ds.rs (md5 tự viết hoặc crate `md-5` nhỏ), client.rs (trait
  `HoyoHttp` để test), notes.rs (parser 3 game → Note, test bằng JSON mẫu dựng theo model genshin.py), checkin.rs, schedule.rs
  (thuần: khi nào poll/điểm danh/thông báo), worker riêng như GachaHub. Secret store qua trait `SecretStore` (Windows DPAPI ở
  respawn-win, Mac = bộ nhớ).
- Service: lệnh `HoyolabSetCookie(String)`, `HoyolabSignOut`, `HoyolabRefresh`, `HoyolabCheckIn(game)`, `HoyolabSetConfig`;
  event `Hoyolab(HoyolabEvent::{Account(roles), Note(Note), CheckIn{game, result}, Error{..}})`.
- UI: trang **HoYoLAB** (hoặc gộp vào Gacha thành trang "HoYoverse" có tab Gacha / Notes): thẻ mỗi game: thanh stamina lớn +
  đếm ngược đầy, reserve, nhiệm vụ ngày, expedition; trạng thái điểm danh hôm nay + công tắc tự điểm danh + nút "Check in now";
  ngưỡng thông báo. Settings: cookie (dán/sign out, chỉ hiện ltuid che bớt).
- Probe: `--hoyolab-test` đọc cookie từ biến môi trường `RESPAWN_HOYOLAB_COOKIE` (không lưu), in roles + note từng biến thể +
  /info điểm danh (KHÔNG sign), che uid một phần.

## Định nghĩa xong
Test: parse cookie (chuỗi header, từng dòng, lọc khoá), DS đúng công thức (vector cố định), parser note 3 game từ JSON mẫu,
lịch poll + backoff + ngưỡng thông báo (không lặp), điểm danh (đã điểm, thành công, -5003, geetest cả hai dạng), chọn biến thể
endpoint. Không gọi API thật trong test. Ảnh Mac (mock note). CI xanh.
