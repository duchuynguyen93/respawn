# Respawn — thiết kế giao diện

## Nguyên tắc

1. **Bìa game là nhân vật chính.** Khung app tối, trung tính, gần như không màu. Màu đến từ ảnh bìa.
2. **Một nút hành động mỗi màn.** Library: nút **Play**. Audio: công tắc bật profile. Màu nhấn chỉ dùng cho
   hành động chính, trạng thái "đang chạy", phần đã kéo của slider và switch bật.
3. **Nhóm bằng bề mặt, không bằng đường kẻ.** Lưới 4px, khoảng thở rộng.
4. **Số đọc nhanh.** Giờ chơi, % volume dùng JetBrains Mono (tabular), còn lại Inter.

## Token

Font: Inter (chép từ `veneer/crates/veneer-app/assets/fonts/Inter.ttf` + OFL) cho chữ;
JetBrains Mono (chép từ `aurum/crates/aurum-app/assets/fonts/` nếu có, kèm OFL; không có thì dùng Inter) cho số.
Icon: Lucide SVG kèm `LICENSE-LUCIDE.txt` (lấy từ veneer/aurum hoặc bundle sẵn của gpui-kit).

| token | giá trị | dùng cho |
|---|---|---|
| bg | #0A0B0E | nền cửa sổ |
| rail | #0E1014 | thanh điều hướng trái |
| surface | #14161B | card, panel chi tiết |
| surface-2 | #1B1E25 | input, hàng trong card |
| surface-3 | #252932 | hover, track slider |
| border | #20242C | viền mảnh khi cần |
| text | #EDEFF3 | chữ chính |
| text-2 | #A4ABB8 | chữ phụ |
| text-3 | #6A7280 | chú thích, overline |
| accent | #FF5A36 | Play, slider, switch bật, vòng chọn ("ember") |
| accent-hover | #FF7452 | |
| live | #3DDC97 | chấm "đang chạy", profile đang hoạt động |
| danger | #F87171 | lỗi |

Chữ trên nút accent: #0A0B0E (đậm). Cỡ chữ: display 28/34 semibold, title 18 semibold, body 14, label 13,
caption 12, overline 11 chữ hoa text-3. Bo góc: 6 (input), 10 (nút, bìa, card), 14 (panel lớn), full (pill).

## Bố cục (mặc định 1360x860, tối thiểu 1100x720)

```
┌ Title bar 44px: ◆ RESPAWN        [ô tìm kiếm 320px  ⌘K]          [● Playing Elden Ring 1:12] ─ □ × ┐
├ Rail 216px ─┬ Nội dung ───────────────────────────────────────────┬ Chi tiết 360px (khi chọn game) ┤
│ ▣ Library   │ overline LIBRARY · 42 games      [Recent|A–Z|Time]  │ bìa lớn 2:3 bo 14               │
│ ♪ Audio     │ chip lọc: All 42 · Steam 30 · Epic 8 · GOG 4 · ★    │ Tên game (title)                │
│ ⚙ Settings  │ ┌───┐┌───┐┌───┐┌───┐┌───┐┌───┐                      │ Steam · ~/steamapps/...         │
│             │ │bìa││bìa││bìa││bìa││bìa││bìa│  thẻ 2:3, rộng 156   │ [ ▶ Play ] (accent, cao 48)     │
│ ─────────── │ └───┘└───┘└───┘└───┘└───┘└───┘  khoảng 16           │ TOTAL 128h 40m · LAST 2 days ago│
│ RECENT      │ tên 1 dòng cắt …, giờ chơi nhỏ text-3               │ biểu đồ 14 ngày (cột mảnh)      │
│ 3 game gần  │                                                     │ Audio profile: [HS80 Game ▾]    │
│ nhất (bìa   │                                                     │ ★ Favorite   ⊘ Hide             │
│ nhỏ 32px)   │                                                     │                                 │
└─────────────┴─────────────────────────────────────────────────────┴─────────────────────────────────┘
```

- Thẻ bìa: ảnh phủ kín, bo 10. Hover: viền 2px text-3 + nút ▶ tròn accent 40px góc dưới phải. Đang chọn: viền 2px
  accent. Đang chạy: chấm live + chữ "PLAYING" góc trên trái trên nền đen 60%.
- Không có ảnh bìa: placeholder sinh tất định từ id: gradient 2 màu (hue lấy từ hash id, độ bão hoà thấp, tối),
  tên game chữ trắng semibold căn dưới trái, logo nguồn nhỏ góc trên phải.
- Cột lưới tính theo chiều rộng còn lại (`floor((w + 16) / (156 + 16))`), thẻ giãn đều.

### Trang Audio

```
│ overline OUTPUT DEVICES                                                          │
│ [● HS80 RGB Wireless  default]  [ Speakers (Realtek) ]  [ ASUS TUF (NVIDIA) ]    │  pill chọn = đặt mặc định
│ overline MIXER · live                                                            │
│ ┌ card ─────────────────────────────────────────────────────────────────────────┐ │
│ │ [icon] Discord          ━━━━━━━━━━━○──────  62   🔇                         │ │
│ │ [icon] eldenring.exe    ━━━━━━━━━━━━━━━━━○  100  🔇                         │ │
│ └───────────────────────────────────────────────────────────────────────────────┘ │
│ overline PROFILES                                     [+ New profile]            │
│ ┌ card: HS80 Game ● active ─ Trigger: Elden Ring ─ Output: HS80 ─ Discord 40% ─ [switch]│
│ └ bấm card mở editor bên phải 360px: tên, trigger (chọn game trong thư viện hoặc gõ exe),│
│   output device (giữ nguyên | thiết bị), danh sách app + slider volume + mute, "Restore when closed" │
```

### Trang Settings

Ngôn ngữ (VI | EN), thư mục Steam (tự dò, sửa được), nút "Rescan library", "Start with Windows", "Close to tray",
khoảng quét tiến trình (2–10 giây), nút "Open data folder", "Copy diagnostics", phiên bản.
