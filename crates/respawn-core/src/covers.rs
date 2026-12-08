//! Cover art cache. A game's own `Cover.local` wins; otherwise `Cover.remote` is downloaded once
//! into `<cache>/Respawn/covers/<safe id>.jpg`. A 404 leaves a `<safe id>.miss` marker so the
//! same URL is not asked again for a week. Network failures leave nothing and are retried on
//! the next call. Only the URL goes out: no account, machine or library information.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use crate::model::{Game, GameId};

const CACHE_SUBDIR: &str = "Respawn/covers";
const COVER_EXT: &str = "jpg";
const MISS_EXT: &str = "miss";
const PART_EXT: &str = "part";
const MISS_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_THREADS: usize = 4;
const MAX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_NAME_LEN: usize = 96;

/// `<cache dir>/Respawn/covers`; `None` when the platform has no cache directory.
pub fn cache_dir() -> Option<PathBuf> {
    dirs::cache_dir().map(|d| d.join(CACHE_SUBDIR))
}

fn fnv1a(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// File-name-safe form of a game id (`steam:730` -> `steam_730`). Anything outside
/// `[A-Za-z0-9._-]` becomes `_`; when that loses more than the `source:` colon, or the name is
/// cut short, a hash of the original id keeps different ids from sharing a file.
pub fn safe_file_stem(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    let mut lossy = false;
    for c in id.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
            out.push(c);
        } else {
            if c != ':' {
                lossy = true;
            }
            out.push('_');
        }
    }
    if out.chars().count() > MAX_NAME_LEN {
        out = out.chars().take(MAX_NAME_LEN).collect();
        lossy = true;
    }
    // A leading dot would hide the file; trailing dots are trimmed by Windows.
    if out.starts_with('.') || out.ends_with('.') || out.is_empty() {
        out = out.trim_matches('.').to_string();
        lossy = true;
    }
    if lossy {
        out.push_str(&format!("-{:08x}", fnv1a(id)));
    }
    out
}

pub fn cover_path(dir: &Path, id: &GameId) -> PathBuf {
    dir.join(format!("{}.{COVER_EXT}", safe_file_stem(id.as_str())))
}

pub fn miss_path(dir: &Path, id: &GameId) -> PathBuf {
    dir.join(format!("{}.{MISS_EXT}", safe_file_stem(id.as_str())))
}

/// True when a miss marker written at `written` still blocks a retry at `now`. A marker from
/// the future (clock moved back) counts as fresh only up to one TTL ahead.
pub fn miss_is_fresh(written: SystemTime, now: SystemTime) -> bool {
    match now.duration_since(written) {
        Ok(age) => age < MISS_TTL,
        Err(e) => e.duration() < MISS_TTL,
    }
}

fn miss_blocks(dir: &Path, id: &GameId, now: SystemTime) -> bool {
    let p = miss_path(dir, id);
    match std::fs::metadata(&p).and_then(|m| m.modified()) {
        Ok(t) if miss_is_fresh(t, now) => true,
        Ok(_) => {
            let _ = std::fs::remove_file(&p);
            false
        }
        Err(_) => false,
    }
}

/// The image to show right now, without touching the network: the game's own local cover, or
/// an already downloaded one.
pub fn resolve(game: &Game, dir: &Path) -> Option<PathBuf> {
    if let Some(local) = &game.cover.local {
        return Some(local.clone());
    }
    let cached = cover_path(dir, &game.id);
    cached.is_file().then_some(cached)
}

/// Games that have a remote cover but nothing local or cached, and no fresh miss marker.
pub fn pending<'a>(games: &'a [Game], dir: &Path, now: SystemTime) -> Vec<(&'a Game, &'a str)> {
    games
        .iter()
        .filter(|g| g.cover.local.is_none())
        .filter_map(|g| {
            let url = g.cover.remote.as_deref()?;
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return None;
            }
            if cover_path(dir, &g.id).is_file() || miss_blocks(dir, &g.id, now) {
                return None;
            }
            Some((g, url))
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    Save,
    /// Not there; do not ask again for a while.
    Miss,
    /// Transient or odd; try again next time.
    Retry,
}

fn classify(status: u16, content_type: Option<&str>) -> Verdict {
    match status {
        200 => {
            let is_image = content_type
                .map(|c| c.trim().to_ascii_lowercase().starts_with("image/"))
                .unwrap_or(false);
            if is_image {
                Verdict::Save
            } else {
                Verdict::Retry
            }
        }
        404 | 410 => Verdict::Miss,
        _ => Verdict::Retry,
    }
}

fn agent() -> ureq::Agent {
    let builder = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .user_agent(concat!("Respawn/", env!("CARGO_PKG_VERSION")))
        .http_status_as_error(false);
    #[cfg(windows)]
    let builder = builder.tls_config(
        ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            // Schannel's own trust store. The default (WebPki) needs a feature we leave off
            // and would panic when the first connection is made.
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build(),
    );
    builder.build().into()
}

fn write_atomic(dest: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let part = dest.with_extension(PART_EXT);
    let result = (|| {
        let mut f = std::fs::File::create(&part)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&part, dest)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

fn fetch_one(agent: &ureq::Agent, dir: &Path, game: &Game, url: &str) -> Option<PathBuf> {
    let dest = cover_path(dir, &game.id);
    let mut resp = match agent.get(url).call() {
        Ok(r) => r,
        Err(e) => {
            log::debug!("cover {}: {e}", game.id.as_str());
            return None;
        }
    };
    let status = resp.status().as_u16();
    let ctype = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    match classify(status, ctype.as_deref()) {
        Verdict::Miss => {
            if let Err(e) = write_atomic(&miss_path(dir, &game.id), b"") {
                log::warn!("cover {}: cannot write miss marker: {e}", game.id.as_str());
            }
            None
        }
        Verdict::Retry => {
            log::debug!(
                "cover {}: status {status}, will retry later",
                game.id.as_str()
            );
            None
        }
        Verdict::Save => {
            let bytes = match resp.body_mut().with_config().limit(MAX_BYTES).read_to_vec() {
                Ok(b) if !b.is_empty() => b,
                Ok(_) => return None,
                Err(e) => {
                    log::debug!("cover {}: body: {e}", game.id.as_str());
                    return None;
                }
            };
            match write_atomic(&dest, &bytes) {
                Ok(()) => {
                    let _ = std::fs::remove_file(miss_path(dir, &game.id));
                    Some(dest)
                }
                Err(e) => {
                    log::warn!(
                        "cover {}: cannot write {}: {e}",
                        game.id.as_str(),
                        dest.display()
                    );
                    None
                }
            }
        }
    }
}

/// Downloads every [`pending`] cover with up to four threads and blocks until done. `on_done`
/// runs on a worker thread for each cover that was saved. Call it from a background thread.
pub fn download_missing<F>(games: &[Game], dir: &Path, on_done: F)
where
    F: Fn(&GameId, &Path) + Sync,
{
    let todo = pending(games, dir, SystemTime::now());
    if todo.is_empty() {
        return;
    }
    if let Err(e) = std::fs::create_dir_all(dir) {
        log::warn!("covers: cannot create {}: {e}", dir.display());
        return;
    }
    let agent = agent();
    let next = AtomicUsize::new(0);
    let workers = MAX_THREADS.min(todo.len());
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((game, url)) = todo.get(i) else {
                        break;
                    };
                    if let Some(path) = fetch_one(&agent, dir, game, url) {
                        on_done(&game.id, &path);
                    }
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Cover, Launch, Source};

    fn game(id: &str, local: Option<&str>, remote: Option<&str>) -> Game {
        Game {
            id: GameId(id.to_string()),
            source: Source::Steam,
            title: "T".into(),
            install_dir: None,
            exe: None,
            launch: Launch::Uri("x".into()),
            cover: Cover {
                local: local.map(PathBuf::from),
                remote: remote.map(str::to_string),
            },
            size_bytes: None,
        }
    }

    #[test]
    fn safe_stem_keeps_plain_ids_readable() {
        assert_eq!(safe_file_stem("steam:730"), "steam_730");
        assert_eq!(safe_file_stem("epic:Fortnite"), "epic_Fortnite");
    }

    #[test]
    fn safe_stem_has_no_path_chars_and_separates_lossy_ids() {
        let a = safe_file_stem("manual:../../evil");
        assert!(!a.contains('/') && !a.contains('\\') && !a.contains(':'));
        assert!(!a.starts_with('.'));
        assert_ne!(safe_file_stem("manual:a/b"), safe_file_stem("manual:a_b"));
        assert_ne!(safe_file_stem("manual:a/b"), safe_file_stem("manual:a\\b"));
        let long = safe_file_stem(&format!("manual:{}", "x".repeat(500)));
        assert!(long.len() < 120);
        assert!(!safe_file_stem("..").is_empty());
    }

    #[test]
    fn miss_marker_lasts_seven_days() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(100 * 24 * 3600);
        assert!(miss_is_fresh(now - Duration::from_secs(6 * 24 * 3600), now));
        assert!(!miss_is_fresh(
            now - Duration::from_secs(8 * 24 * 3600),
            now
        ));
        assert!(miss_is_fresh(now + Duration::from_secs(3600), now));
        assert!(!miss_is_fresh(
            now + Duration::from_secs(30 * 24 * 3600),
            now
        ));
    }

    #[test]
    fn classify_status_and_type() {
        assert_eq!(classify(200, Some("image/jpeg")), Verdict::Save);
        assert_eq!(classify(200, Some(" Image/PNG; x=1")), Verdict::Save);
        assert_eq!(classify(200, Some("text/html")), Verdict::Retry);
        assert_eq!(classify(200, None), Verdict::Retry);
        assert_eq!(classify(404, None), Verdict::Miss);
        assert_eq!(classify(503, Some("image/jpeg")), Verdict::Retry);
    }

    #[test]
    fn resolve_prefers_local_then_cache() {
        let tmp = tempfile::tempdir().unwrap();
        let g = game("steam:1", Some("C:\\a.jpg"), Some("https://x/1.jpg"));
        assert_eq!(resolve(&g, tmp.path()), Some(PathBuf::from("C:\\a.jpg")));
        let g = game("steam:2", None, Some("https://x/2.jpg"));
        assert_eq!(resolve(&g, tmp.path()), None);
        std::fs::write(cover_path(tmp.path(), &g.id), b"x").unwrap();
        assert_eq!(resolve(&g, tmp.path()), Some(cover_path(tmp.path(), &g.id)));
    }

    #[test]
    fn pending_skips_local_cached_fresh_miss_and_bad_urls() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let games = vec![
            game("steam:1", Some("C:\\a.jpg"), Some("https://x/1.jpg")),
            game("steam:2", None, Some("https://x/2.jpg")),
            game("steam:3", None, Some("https://x/3.jpg")),
            game("steam:4", None, Some("https://x/4.jpg")),
            game("steam:5", None, Some("file:///etc/passwd")),
            game("epic:6", None, None),
        ];
        std::fs::write(cover_path(dir, &games[2].id), b"x").unwrap();
        std::fs::write(miss_path(dir, &games[3].id), b"").unwrap();
        let now = SystemTime::now();
        let ids: Vec<_> = pending(&games, dir, now)
            .iter()
            .map(|(g, _)| g.id.as_str().to_string())
            .collect();
        assert_eq!(ids, ["steam:2"]);
        // Eight days later the miss marker no longer blocks, and is removed.
        let later = now + Duration::from_secs(8 * 24 * 3600);
        let ids: Vec<_> = pending(&games, dir, later)
            .iter()
            .map(|(g, _)| g.id.as_str().to_string())
            .collect();
        assert_eq!(ids, ["steam:2", "steam:4"]);
        assert!(!miss_path(dir, &games[3].id).exists());
    }

    #[test]
    fn write_atomic_leaves_no_part_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("a.jpg");
        write_atomic(&dest, b"abc").unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"abc");
        assert!(!dest.with_extension(PART_EXT).exists());
    }
}
