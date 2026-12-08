//! Game covers: local files decoded and scaled off the UI thread, kept in a bounded LRU, plus
//! the deterministic placeholder colours for games without art.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;

use gpui_kit::{Hsla, RenderImage};
use image::imageops::FilterType;
use image::{Frame, RgbaImage};
use respawn_core::GameId;

/// Number of covers kept decoded (each is 312x468 BGRA, about 0.6 MB).
pub const CAPACITY: usize = 160;
/// Twice the 156 px card width, 2:3.
pub const COVER_W: u32 = 312;
pub const COVER_H: u32 = 468;

/// What the cache knows about a game.
pub enum Lookup {
    Ready(Arc<RenderImage>),
    /// No usable art: draw the placeholder.
    Missing,
    /// Not loaded yet.
    Loading,
}

#[derive(Default)]
pub struct CoverCache {
    /// `None` records "no usable art" so the file is not read again.
    entries: HashMap<GameId, Option<Arc<RenderImage>>>,
    /// Least recently used first.
    order: VecDeque<GameId>,
    pending: HashSet<GameId>,
}

impl CoverCache {
    pub fn lookup(&mut self, id: &GameId) -> Lookup {
        match self.entries.get(id) {
            None => Lookup::Loading,
            Some(None) => Lookup::Missing,
            Some(Some(img)) => {
                let img = img.clone();
                if let Some(i) = self.order.iter().position(|k| k == id)
                    && let Some(k) = self.order.remove(i)
                {
                    self.order.push_back(k);
                }
                Lookup::Ready(img)
            }
        }
    }

    /// True once per game that is neither cached nor being loaded; marks it as loading.
    pub fn begin_load(&mut self, id: &GameId) -> bool {
        !self.entries.contains_key(id) && self.pending.insert(id.clone())
    }

    pub fn finish_load(&mut self, id: GameId, img: Option<Arc<RenderImage>>) {
        self.pending.remove(&id);
        if self.entries.insert(id.clone(), img).is_none() {
            self.order.push_back(id);
        }
        while self.entries.len() > CAPACITY {
            match self.order.pop_front() {
                Some(old) => {
                    self.entries.remove(&old);
                }
                None => break,
            }
        }
    }

    /// Forgets what is known about one game (its art just appeared on disk).
    pub fn forget(&mut self, id: &GameId) {
        if self.entries.remove(id).is_some()
            && let Some(i) = self.order.iter().position(|k| k == id)
        {
            self.order.remove(i);
        }
    }

    /// Forgets everything (the art path of a game may have changed after a rescan).
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Blocking: decodes the file and scales it to fill `COVER_W` x `COVER_H`. Call off the UI thread.
pub fn load(path: &Path) -> Option<Arc<RenderImage>> {
    let bytes = std::fs::read(path)
        .map_err(|e| log::warn!("cannot read cover {}: {e}", path.display()))
        .ok()?;
    let img = build(&bytes);
    if img.is_none() {
        log::warn!("cannot decode cover {}", path.display());
    }
    img
}

fn build(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let decoded = image::load_from_memory(bytes).ok()?;
    let fitted = decoded
        .resize_to_fill(COVER_W, COVER_H, FilterType::Triangle)
        .into_rgba8();
    Some(render_image(fitted))
}

/// GPUI wants BGRA.
fn render_image(mut rgba: RgbaImage) -> Arc<RenderImage> {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![Frame::new(rgba)]))
}

/// FNV-1a, so the placeholder of a game never changes between runs or Rust versions.
pub fn fnv1a(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Two dark, low-saturation colours (top-left, bottom-right) derived from the game id and title.
pub fn placeholder_colors(id: &str, title: &str) -> (Hsla, Hsla) {
    let h = fnv1a(&format!("{id}|{title}"));
    let hue = (h % 360) as f32 / 360.0;
    let shift = (25 + (h >> 16) % 40) as f32 / 360.0;
    let sat = 0.28 + ((h >> 32) % 12) as f32 / 100.0;
    let top = Hsla {
        h: hue,
        s: sat,
        l: 0.24,
        a: 1.0,
    };
    let bottom = Hsla {
        h: (hue + shift).fract(),
        s: sat * 0.9,
        l: 0.11,
        a: 1.0,
    };
    (top, bottom)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: usize) -> GameId {
        GameId(format!("steam:{n}"))
    }

    #[test]
    fn evicts_least_recently_used_beyond_capacity() {
        let mut c = CoverCache::default();
        for n in 0..CAPACITY {
            assert!(c.begin_load(&id(n)));
            c.finish_load(id(n), None);
        }
        c.finish_load(id(CAPACITY), None);
        assert_eq!(c.len(), CAPACITY);
        assert!(matches!(c.lookup(&id(0)), Lookup::Loading));
        assert!(matches!(c.lookup(&id(1)), Lookup::Missing));
    }

    #[test]
    fn begin_load_is_once_per_game() {
        let mut c = CoverCache::default();
        assert!(c.begin_load(&id(1)));
        assert!(!c.begin_load(&id(1)));
        c.finish_load(id(1), None);
        assert!(!c.begin_load(&id(1)));
    }

    fn encode(w: u32, h: u32, format: image::ImageFormat) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(w, h, image::Rgb([200, 100, 50]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    #[test]
    fn covers_are_scaled_to_the_card_size_and_garbage_is_rejected() {
        for (w, h, f) in [
            (600, 900, image::ImageFormat::Jpeg),
            (1000, 1000, image::ImageFormat::Png),
            (100, 150, image::ImageFormat::Png),
        ] {
            let img = build(&encode(w, h, f)).expect("decodes");
            assert_eq!(
                img.as_bytes(0).unwrap().len() as u32,
                COVER_W * COVER_H * 4,
                "{w}x{h}"
            );
        }
        assert!(build(b"not an image").is_none());
    }

    #[test]
    fn load_reads_a_file_and_reports_a_missing_one() {
        let dir = tempdir();
        let path = dir.join("c.jpg");
        std::fs::write(&path, encode(600, 900, image::ImageFormat::Jpeg)).unwrap();
        assert!(load(&path).is_some());
        assert!(load(&dir.join("nope.jpg")).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    fn tempdir() -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("respawn-covers-{}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn placeholder_is_deterministic_dark_and_varied() {
        let a = placeholder_colors("steam:1", "Elden Ring");
        assert_eq!(a, placeholder_colors("steam:1", "Elden Ring"));
        let b = placeholder_colors("steam:2", "Hades II");
        assert_ne!(a, b);
        assert!(a.0.l < 0.3 && a.1.l < 0.2 && a.0.s < 0.45);
        assert_eq!(fnv1a(""), 0xcbf2_9ce4_8422_2325);
    }
}
