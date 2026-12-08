# M5 — Tự sao lưu save game

Dữ liệu vị trí save: Ludusavi manifest (code MIT, dữ liệu từ PCGamingWiki — nhiều khả năng CC BY-NC-SA) ⇒ tải lúc chạy,
không nhúng vào repo, ghi công trong Settings ▸ About + README. Chi tiết schema: `docs/plans/research-m4-m5.md`.

## Manifest
- Tải `manifest.yaml` (~18 MB) lần đầu bật tính năng + mỗi 7 ngày, If-None-Match/ETag. Parse bằng `serde_yaml` (hoặc
  `serde_norway`/`yaml-rust2` — chọn crate còn bảo trì, kiểm license) trên thread nền, rồi **lọc** chỉ game trong thư viện:
  khớp Steam theo `steam.id` + `id.steamExtra`, GOG theo `gog.id` + `id.gogExtra`, còn lại theo tên chuẩn hoá (bỏ dấu,
  ký tự đặc biệt, ™®) hoặc `alias`. Lưu tập con `<data>/saves/manifest-subset.json` + ETag. Không giữ 18 MB trong RAM.
- Người dùng sửa được: thêm đường dẫn save tay cho game (ghi đè/ bổ sung), tắt sao lưu từng game.

## Giải đường dẫn
- Thay placeholder theo bảng research (<base> = install_dir, <root> = thư mục library cha, <home>, <winAppData>,
  <winLocalAppData>, <winLocalAppDataLow>, <winDocuments> qua SHGetKnownFolderPath, <winPublic>, <winProgramData>, <winDir>,
  <storeUserId>: Steam = các thư mục trong `<steam>/userdata/*` (và `*` nếu không biết), <osUserName>).
- Chỉ lấy mục `when` khớp os windows (hoặc không có os) và store khớp nguồn game (hoặc không có store). Chỉ tag `save`
  (config tuỳ chọn, mặc định không). Glob `*`, `**` tự viết hoặc crate `globset`/`glob` (kiểm license).
- Registry (tag save): export bằng `RegSaveKey`? KHÔNG — đọc giá trị và lưu `registry.json` (khoá, tên, kiểu, dữ liệu), restore
  bằng ghi lại. Làm sau cùng trong M5, có thể để M5b nếu tốn.
- Bỏ qua file > 2 GB tổng mỗi lần (cảnh báo), bỏ qua đường dẫn nằm trong thư mục cài game nếu là thư mục quá lớn (> 500 MB) ⇒ báo.

## Sao lưu
- Kích hoạt: game dừng (WatchEvent::Stopped) + 15 giây (game cloud sync xong ghi file) ⇒ backup. Nút "Back up now".
- Định dạng: `<backup_root>/<game id an toàn>/<YYYY-MM-DD_HH-MM-SS>.zip` (crate `zip`, deflate) + `manifest.json` trong zip:
  danh sách file (đường dẫn gốc đã giải, kích thước, mtime, hash xxh3/fnv), registry. Bỏ qua nếu không có gì đổi so với bản
  gần nhất (so mtime+size+hash).
- Giữ N bản gần nhất (mặc định 10, chỉnh được), xoá bản cũ hơn. Thư mục backup mặc định `<Documents>\Respawn Backups`, đổi
  được (ổ khác / thư mục cloud sync).
- Ghi zip vào file `.part` rồi rename; lỗi giữa chừng không để lại zip hỏng.

## Khôi phục
- UI chọn bản ⇒ xem danh sách file ⇒ "Restore": chỉ khi game KHÔNG chạy; trước khi ghi đè tự tạo một bản "before-restore"
  của hiện trạng; ghi từng file về đúng đường dẫn gốc (tạo thư mục), registry ghi lại. Báo cáo file ok/lỗi.

## UI
- Panel chi tiết game: mục "Saves": vị trí save đã giải (số file, dung lượng), bản gần nhất, nút Back up now / Restore… /
  mở thư mục, công tắc tắt cho game.
- Settings: bật/tắt tính năng, thư mục backup, giữ N bản, cập nhật manifest (ngày, nút cập nhật), ghi công Ludusavi + PCGamingWiki.
- Mock: vài game có save giả trong thư mục tạm.

## Định nghĩa xong
Test: lọc manifest (YAML mẫu nhỏ), giải placeholder + when, glob, chọn file, khử trùng không đổi, xoay vòng N bản, zip khứ
hồi (backup → restore vào thư mục tạm → so hash), before-restore, chặn restore khi game chạy. CI xanh, ảnh Mac.
