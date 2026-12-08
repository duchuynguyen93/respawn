# Tra cứu cho M4 (HoYoLAB) và M5 (sao lưu save) — 2026-12-08

Nguồn đã tải: `/private/tmp/claude-501/s/595562617064/scratchpad/hoyolab/` (genshin.py seriaati/genshin.py MIT pushed
2026-12-06; Starward MIT pushed 2026-12-07; ludusavi-manifest). Chưa gọi API thật (không có cookie) ⇒ mọi thứ UNVERIFIED khi chạy.

## Điểm danh (genshin.py daily.py, routes.py:224-227)
- POST `<base>/sign` (query act_id + lang), không body, không DS ở global. Header `x-rpc-signgame` hk4e/hkrpg/zzz,
  `referer: https://act.hoyolab.com/`. Cookie ltuid_v2/ltoken_v2(/ltmid_v2).
  - Genshin: `https://sg-hk4e-api.hoyolab.com/event/sol` act_id `e202102251931481`
  - HSR: `https://sg-public-api.hoyolab.com/event/luna/hkrpg/os` act_id `e202303301540311`
  - ZZZ: `https://sg-public-api.hoyolab.com/event/luna/zzz/os` act_id `e202406031448091`
  - `/info` (GET) trả is_sign, total_sign_day.
- retcode -5003 = đã điểm danh. Geetest: retcode ∈ {10035, 5003, 10041, 1034} HOẶC retcode 0 mà data.gt_result.risk_code ≠ 0
  ⇒ dính captcha: KHÔNG tự giải, báo user mở HoYoLAB điểm danh tay.

## Ghi chú thời gian thực — hai nguồn lệch nhau
- genshin.py: Genshin `https://sg-public-api.hoyolab.com/event/game_record/genshin/api/dailyNote`, HSR
  `https://bbs-api-os.hoyolab.com/game_record/hkrpg/api/note`, ZZZ `https://sg-act-public-api.hoyolab.com/event/game_record_zzz/api/zzz/note`;
  có DS overseas salt `6s25p5ox5y14umn1p61aqyyvbvvl3lrt`, `t,r,md5("salt=..&t=..&r=..")`, x-rpc-app_version 1.5.0, client_type 5.
- Starward: `https://sg-act-public-api.hoyolab.com/event/game_record/app/{genshin/api/dailyNote|hkrpg/api/note}`, ZZZ như trên,
  KHÔNG gửi DS, app_version 4.24.0, client_type 5, referer act.hoyolab.com. Query `server` + `role_id`.
- ⇒ M4 làm cả hai biến thể, thử Starward trước, lỗi thì genshin.py; probe in kết quả từng biến thể.
- Role: `https://api-account-os.hoyolab.com/account/binding/api/getUserGameRolesByCookieToken?game_biz=hk4e_global|hkrpg_global|nap_global`
  (fallback bỏ `/account/`). Trả game_uid, region, nickname, level.
- Lỗi: 10001 cookie hỏng, 10101/-500004 quá tần suất, 10102 dữ liệu không công khai, 10104 không có quyền notes.
- Tần suất: notes 15 phút/lần/game (chỉ khi app chạy), điểm danh 1 lần/ngày sau 00:05 giờ server (UTC+8), có jitter.
- Rủi ro: HoYoverse siết chống tool tự động (tin 11/2025, chưa đọc toàn văn ToS) ⇒ báo user, mặc định TẮT tự điểm danh.

## Ludusavi manifest
- Code MIT; **dữ liệu lấy từ PCGamingWiki (nhiều khả năng CC BY-NC-SA 3.0)** ⇒ không nhúng vào repo, tải lúc chạy, ghi công,
  dùng cá nhân/phi thương mại.
- URL `https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/refs/heads/data/data/manifest.yaml` (~17.9 MB YAML,
  ~53.6k game, cập nhật mỗi 6 giờ), dùng ETag/If-None-Match. Không có JSON chính thức ⇒ tải về, parse một lần, lọc chỉ game
  trong thư viện (theo steam id / gog id / tên), lưu tập con JSON.
- Khoá: files{path: {tags[save|config], when[{os, store}]}}, registry, installDir, steam.id, gog.id, id.steamExtra/gogExtra, alias.
- Placeholder: <root> <game> <base> <home> <storeGameId> <storeUserId> <osUserName> <winAppData> <winLocalAppData>
  <winLocalAppDataLow> <winDocuments> <winPublic> <winProgramData> <winDir> <xdgData> <xdgConfig>. Path có glob (*, **).
