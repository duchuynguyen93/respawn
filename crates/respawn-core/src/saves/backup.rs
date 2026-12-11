//! Backup zips: `<backup root>/<safe game id>/<YYYY-MM-DD_HH-MM-SS>[-NN][_before-restore].zip`.
//!
//! Inside, the files are stored as `files/000000`, `files/000001`, ... and `manifest.json` maps
//! each one back to its original absolute path, size, mtime and MD5. Entry names never come
//! from the game's paths, so a zip cannot name a path outside itself; restore reads the real
//! destination from `manifest.json` and checks it (see `restore`).
//!
//! The zip is written to `<name>.zip.part` and renamed when complete, so a crash or a full disk
//! never leaves a broken `.zip`. Nothing is backed up when the files are the same as in the
//! latest backup (size, then MD5; mtime is only recorded), unless forced.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::SavesError;
use super::resolve::{SaveScan, ScannedFile};
use crate::hoyolab::schedule::day_string;

pub const MANIFEST_NAME: &str = "manifest.json";
const FORMAT_VERSION: u32 = 1;
const BEFORE_RESTORE_SUFFIX: &str = "_before-restore";
/// "Before restore" safety copies kept per game.
pub const KEEP_BEFORE_RESTORE: usize = 3;
const MAX_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupKind {
    /// Automatic after the game stopped, or "Back up now".
    Auto,
    /// The state that was on disk just before a restore overwrote it.
    BeforeRestore,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    /// The original absolute path.
    pub path: String,
    /// The zip entry (`files/000000`).
    pub entry: String,
    pub size: u64,
    pub mtime: u64,
    pub md5: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupManifest {
    pub version: u32,
    pub game: String,
    pub title: String,
    pub created: u64,
    pub kind: BackupKind,
    pub files: Vec<FileRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupInfo {
    pub path: PathBuf,
    pub name: String,
    pub created: u64,
    pub kind: BackupKind,
    pub files: u32,
    /// Sum of the original file sizes.
    pub bytes: u64,
    pub zip_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackupOutcome {
    Created(BackupInfo),
    /// Same files as the latest backup.
    Unchanged,
    /// No save file exists yet.
    NothingToBackUp,
    /// Over the size limit: see the scan warnings.
    TooLarge,
}

pub struct BackupRequest<'a> {
    pub game_id: &'a str,
    pub title: &'a str,
    pub scan: &'a SaveScan,
    /// `<backup root>/<safe game id>`.
    pub dir: &'a Path,
    pub now: u64,
    /// Local time zone offset, for the file name.
    pub utc_offset: i64,
    pub keep: usize,
    pub kind: BackupKind,
    /// Write even if nothing changed.
    pub force: bool,
}

pub fn md5_file(path: &Path) -> io::Result<String> {
    let mut f = File::open(path)?;
    let mut h = Md5::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `YYYY-MM-DD_HH-MM-SS` in local time.
pub fn stamp(now: u64, utc_offset: i64) -> String {
    let t = now as i64 + utc_offset;
    let (day, secs) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    format!(
        "{}_{:02}-{:02}-{:02}",
        day_string(day),
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// `(stamp, sequence, kind)` of a file name this module wrote, `None` for anything else.
fn parse_name(file: &str) -> Option<(String, u32, BackupKind)> {
    let stem = file.strip_suffix(".zip")?;
    let (stem, kind) = match stem.strip_suffix(BEFORE_RESTORE_SUFFIX) {
        Some(s) => (s, BackupKind::BeforeRestore),
        None => (stem, BackupKind::Auto),
    };
    let ts = stem.get(..19)?;
    let b = ts.as_bytes();
    let shape = b"dddd-dd-dd_dd-dd-dd";
    if !b.iter().zip(shape).all(|(c, s)| {
        if *s == b'd' {
            c.is_ascii_digit()
        } else {
            c == s
        }
    }) {
        return None;
    }
    let rest = &stem[19..];
    let seq = match rest.strip_prefix('-') {
        None if rest.is_empty() => 0,
        Some(n) => n.parse().ok()?,
        None => return None,
    };
    Some((ts.to_string(), seq, kind))
}

fn file_name_for(stamp: &str, seq: u32, kind: BackupKind) -> String {
    let seq = if seq == 0 {
        String::new()
    } else {
        format!("-{seq:02}")
    };
    let suffix = match kind {
        BackupKind::Auto => "",
        BackupKind::BeforeRestore => BEFORE_RESTORE_SUFFIX,
    };
    format!("{stamp}{seq}{suffix}.zip")
}

pub fn read_manifest(zip_path: &Path) -> Result<BackupManifest, SavesError> {
    let mut z = ZipArchive::new(File::open(zip_path)?)?;
    let entry = z.by_name(MANIFEST_NAME)?;
    let mut text = String::new();
    entry.take(MAX_MANIFEST_BYTES).read_to_string(&mut text)?;
    let m: BackupManifest = serde_json::from_str(&text)?;
    if m.version != FORMAT_VERSION {
        return Err(SavesError::Format(format!(
            "backup format {} is not supported",
            m.version
        )));
    }
    Ok(m)
}

/// Backups of one game, newest first. Files that are not ours are ignored; a zip that cannot
/// be read is listed with what the file name and size say.
pub fn list(dir: &Path) -> Vec<BackupInfo> {
    let mut found: Vec<((String, u32), BackupInfo)> = Vec::new();
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some((ts, seq, kind)) = parse_name(&name) else {
            continue;
        };
        let path = e.path();
        let zip_bytes = e.metadata().map_or(0, |m| m.len());
        let info = match read_manifest(&path) {
            Ok(m) => BackupInfo {
                created: m.created,
                kind,
                files: m.files.len() as u32,
                bytes: m.files.iter().map(|f| f.size).sum(),
                zip_bytes,
                name,
                path,
            },
            Err(err) => {
                log::warn!("saves: cannot read {}: {err}", path.display());
                BackupInfo {
                    created: 0,
                    kind,
                    files: 0,
                    bytes: 0,
                    zip_bytes,
                    name,
                    path,
                }
            }
        };
        found.push(((ts, seq), info));
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, i)| i).collect()
}

fn newest_name(dir: &Path) -> Option<(String, u32)> {
    fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|e| parse_name(&e.file_name().to_string_lossy()))
        .map(|(ts, seq, _)| (ts, seq))
        .max()
}

/// Zips that a restore is reading right now: rotation must not delete them.
static RESTORING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Keeps a zip out of rotation until dropped.
pub(super) struct RestoreGuard(PathBuf);

impl RestoreGuard {
    pub(super) fn new(zip: &Path) -> Self {
        RESTORING
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(zip.to_path_buf());
        RestoreGuard(zip.to_path_buf())
    }
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        let mut v = RESTORING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(i) = v.iter().position(|p| p == &self.0) {
            v.remove(i);
        }
    }
}

fn is_being_restored(p: &Path) -> bool {
    let v = RESTORING.lock().unwrap_or_else(PoisonError::into_inner);
    v.iter().any(|r| {
        r == p || matches!((fs::canonicalize(r), fs::canonicalize(p)), (Ok(a), Ok(b)) if a == b)
    })
}

/// Deletes the oldest backups beyond `keep` (and the oldest safety copies beyond
/// [`KEEP_BEFORE_RESTORE`]). Only files with this module's names are touched, and never a
/// zip that is being restored.
pub fn rotate(dir: &Path, keep: usize) {
    let all = list(dir);
    for (kind, limit) in [
        (BackupKind::Auto, keep.max(1)),
        (BackupKind::BeforeRestore, KEEP_BEFORE_RESTORE),
    ] {
        for old in all.iter().filter(|b| b.kind == kind).skip(limit) {
            if is_being_restored(&old.path) {
                continue;
            }
            if let Err(e) = fs::remove_file(&old.path) {
                log::warn!("saves: cannot delete {}: {e}", old.path.display());
            }
        }
    }
}

fn remove_stale_parts(dir: &Path) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.ends_with(".zip.part") {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// True when `now` equals the newest regular backup, file by file.
fn same_as_latest(dir: &Path, files: &[ScannedFile]) -> bool {
    let Some(prev) = list(dir)
        .into_iter()
        .find(|b| b.kind == BackupKind::Auto && b.files > 0)
    else {
        return false;
    };
    let Ok(prev) = read_manifest(&prev.path) else {
        return false;
    };
    if prev.files.len() != files.len() {
        return false;
    }
    let old: HashMap<&str, &FileRecord> = prev.files.iter().map(|f| (f.path.as_str(), f)).collect();
    files.iter().all(|f| {
        let Some(p) = old.get(f.path.to_string_lossy().as_ref()) else {
            return false;
        };
        if p.size != f.size {
            return false;
        }
        md5_file(&f.path).is_ok_and(|h| h == p.md5)
    })
}

pub fn backup(req: &BackupRequest) -> Result<BackupOutcome, SavesError> {
    backup_with(req, true)
}

/// [`backup`], optionally without rotation. A restore makes its safety copy without it: the
/// zip being restored is old, and rotation could count it out.
pub(super) fn backup_with(
    req: &BackupRequest,
    rotate_after: bool,
) -> Result<BackupOutcome, SavesError> {
    if req.scan.over_limit {
        return Ok(BackupOutcome::TooLarge);
    }
    if req.scan.files.is_empty() {
        return Ok(BackupOutcome::NothingToBackUp);
    }
    fs::create_dir_all(req.dir)?;
    remove_stale_parts(req.dir);
    if !req.force && same_as_latest(req.dir, &req.scan.files) {
        return Ok(BackupOutcome::Unchanged);
    }

    let ts = stamp(req.now, req.utc_offset);
    let seq = match newest_name(req.dir) {
        Some((t, s)) if t == ts => s + 1,
        _ => 0,
    };
    let name = file_name_for(&ts, seq, req.kind);
    let final_path = req.dir.join(&name);
    let part = req.dir.join(format!("{name}.part"));
    let written = write_zip(&part, req);
    let manifest = match written {
        Ok(m) => m,
        Err(e) => {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
    };
    if manifest.files.is_empty() {
        let _ = fs::remove_file(&part);
        return Ok(BackupOutcome::NothingToBackUp);
    }
    if let Err(e) = fs::rename(&part, &final_path) {
        let _ = fs::remove_file(&part);
        return Err(e.into());
    }
    if rotate_after {
        rotate(req.dir, req.keep);
    }
    Ok(BackupOutcome::Created(BackupInfo {
        zip_bytes: fs::metadata(&final_path).map_or(0, |m| m.len()),
        created: manifest.created,
        kind: req.kind,
        files: manifest.files.len() as u32,
        bytes: manifest.files.iter().map(|f| f.size).sum(),
        name,
        path: final_path,
    }))
}

fn write_zip(part: &Path, req: &BackupRequest) -> Result<BackupManifest, SavesError> {
    let out = BufWriter::new(File::create(part)?);
    let mut zip = ZipWriter::new(out);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut records = Vec::with_capacity(req.scan.files.len());
    let mut buf = vec![0u8; 256 * 1024];
    for f in &req.scan.files {
        let Some(path) = f.path.to_str() else {
            log::warn!(
                "saves: skipping a path that is not UTF-8: {}",
                f.path.display()
            );
            continue;
        };
        let mut src = match File::open(&f.path) {
            Ok(s) => s,
            Err(e) => {
                // Gone or locked since the scan: leave it out, the next run will see it.
                log::warn!("saves: skipping {}: {e}", f.path.display());
                continue;
            }
        };
        let entry = format!("files/{:06}", records.len());
        zip.start_file(entry.as_str(), opts)?;
        let mut h = Md5::new();
        let mut size = 0u64;
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            zip.write_all(&buf[..n])?;
            size += n as u64;
        }
        records.push(FileRecord {
            path: path.to_string(),
            entry,
            size,
            mtime: f.mtime,
            md5: hex(&h.finalize()),
        });
    }
    let manifest = BackupManifest {
        version: FORMAT_VERSION,
        game: req.game_id.to_string(),
        title: req.title.to_string(),
        created: req.now,
        kind: req.kind,
        files: records,
    };
    zip.start_file(MANIFEST_NAME, opts)?;
    zip.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
    let mut out = zip.finish()?;
    out.flush()?;
    out.get_ref().sync_all()?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::super::resolve::scan;
    use super::*;

    fn touch(p: &Path, body: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }

    fn pat(p: &Path) -> String {
        p.to_string_lossy().replace('\\', "/")
    }

    struct Rig {
        _d: tempfile::TempDir,
        saves: PathBuf,
        dir: PathBuf,
    }

    fn rig() -> Rig {
        let d = tempfile::tempdir().unwrap();
        let saves = d.path().join("saves");
        touch(&saves.join("a.sav"), "alpha");
        touch(&saves.join("sub/b.sav"), "bravo");
        let dir = d.path().join("backups/steam_1");
        Rig { _d: d, saves, dir }
    }

    fn run(r: &Rig, now: u64, keep: usize, force: bool) -> BackupOutcome {
        let sc = scan(&[pat(&r.saves)], None);
        backup(&BackupRequest {
            game_id: "steam:1",
            title: "G",
            scan: &sc,
            dir: &r.dir,
            now,
            utc_offset: 7 * 3600,
            keep,
            kind: BackupKind::Auto,
            force,
        })
        .unwrap()
    }

    #[test]
    fn stamp_is_local_time() {
        // 2026-12-08 00:30:05 UTC at UTC+7.
        assert_eq!(stamp(1_796_689_805, 7 * 3600), "2026-12-08_07-30-05");
        assert_eq!(stamp(0, 0), "1970-01-01_00-00-00");
    }

    #[test]
    fn names_round_trip_and_sort_in_time_order() {
        for (seq, kind) in [
            (0, BackupKind::Auto),
            (3, BackupKind::Auto),
            (0, BackupKind::BeforeRestore),
        ] {
            let n = file_name_for("2026-01-02_03-04-05", seq, kind);
            assert_eq!(
                parse_name(&n),
                Some(("2026-01-02_03-04-05".to_string(), seq, kind)),
                "{n}"
            );
        }
        assert_eq!(parse_name("notes.zip"), None);
        assert_eq!(parse_name("2026-01-02_03-04-05.zip.part"), None);
        assert_eq!(parse_name("2026-01-02_03-04-05x.zip"), None);
    }

    #[test]
    fn backup_writes_zip_with_manifest_and_skips_unchanged() {
        let r = rig();
        let BackupOutcome::Created(info) = run(&r, 1_800_000_000, 10, false) else {
            panic!("expected a backup");
        };
        assert_eq!(info.files, 2);
        assert_eq!(info.bytes, 10);
        assert!(info.name.ends_with(".zip"));
        let m = read_manifest(&info.path).unwrap();
        assert_eq!(m.game, "steam:1");
        assert!(m.files.iter().all(|f| f.entry.starts_with("files/")));
        assert_eq!(m.files[0].md5, md5_file(&r.saves.join("a.sav")).unwrap());
        // No `.part` left, and the same files make no new backup.
        assert!(
            !fs::read_dir(&r.dir)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().ends_with(".part"))
        );
        assert_eq!(run(&r, 1_800_000_100, 10, false), BackupOutcome::Unchanged);
        assert_eq!(list(&r.dir).len(), 1);
        // Touching mtime only (same bytes) is still unchanged: the hash decides.
        let f = fs::OpenOptions::new()
            .write(true)
            .open(r.saves.join("a.sav"))
            .unwrap();
        f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5000))
            .unwrap();
        assert_eq!(run(&r, 1_800_000_200, 10, false), BackupOutcome::Unchanged);
        // Forced: a new one, same second gets a sequence number and sorts last.
        let BackupOutcome::Created(a) = run(&r, 1_800_000_200, 10, true) else {
            panic!()
        };
        let BackupOutcome::Created(b) = run(&r, 1_800_000_200, 10, true) else {
            panic!()
        };
        assert_ne!(a.name, b.name);
        assert_eq!(list(&r.dir)[0].name, b.name);
        // A real edit changes it.
        touch(&r.saves.join("a.sav"), "alpha2");
        assert!(matches!(
            run(&r, 1_800_000_300, 10, false),
            BackupOutcome::Created(_)
        ));
        // A new file too.
        touch(&r.saves.join("c.sav"), "c");
        assert!(matches!(
            run(&r, 1_800_000_400, 10, false),
            BackupOutcome::Created(_)
        ));
    }

    #[test]
    fn rotation_keeps_the_newest_n() {
        let r = rig();
        for i in 0..5u64 {
            touch(&r.saves.join("a.sav"), &format!("v{i}"));
            assert!(matches!(
                run(&r, 1_800_000_000 + i * 60, 3, false),
                BackupOutcome::Created(_)
            ));
        }
        let l = list(&r.dir);
        assert_eq!(l.len(), 3);
        assert_eq!(
            l.iter().map(|b| b.created).collect::<Vec<_>>(),
            [1_800_000_240, 1_800_000_180, 1_800_000_120]
        );
        // Other files in the folder are left alone.
        touch(&r.dir.join("notes.txt"), "mine");
        rotate(&r.dir, 1);
        assert_eq!(list(&r.dir).len(), 1);
        assert!(r.dir.join("notes.txt").exists());
    }

    #[test]
    fn nothing_to_back_up_and_too_large() {
        let r = rig();
        let empty = scan(&[pat(&r.saves.join("none"))], None);
        fn req<'a>(r: &'a Rig, sc: &'a SaveScan) -> BackupRequest<'a> {
            BackupRequest {
                game_id: "steam:1",
                title: "G",
                scan: sc,
                dir: &r.dir,
                now: 1,
                utc_offset: 0,
                keep: 3,
                kind: BackupKind::Auto,
                force: false,
            }
        }
        assert_eq!(
            backup(&req(&r, &empty)).unwrap(),
            BackupOutcome::NothingToBackUp
        );
        let mut big = scan(&[pat(&r.saves)], None);
        big.over_limit = true;
        assert_eq!(backup(&req(&r, &big)).unwrap(), BackupOutcome::TooLarge);
        assert!(list(&r.dir).is_empty());
    }

    #[test]
    fn a_failed_write_leaves_no_zip() {
        let r = rig();
        let sc = scan(&[pat(&r.saves)], None);
        // The folder for the backups is a file: creating it fails.
        touch(&r.dir, "in the way");
        let res = backup(&BackupRequest {
            game_id: "steam:1",
            title: "G",
            scan: &sc,
            dir: &r.dir,
            now: 1,
            utc_offset: 0,
            keep: 3,
            kind: BackupKind::Auto,
            force: false,
        });
        assert!(res.is_err());
        // Files that vanish between scan and write are skipped, the rest is backed up.
        fs::remove_file(&r.dir).unwrap();
        fs::remove_file(r.saves.join("a.sav")).unwrap();
        let BackupOutcome::Created(info) = backup(&BackupRequest {
            game_id: "steam:1",
            title: "G",
            scan: &sc,
            dir: &r.dir,
            now: 2,
            utc_offset: 0,
            keep: 3,
            kind: BackupKind::Auto,
            force: false,
        })
        .unwrap() else {
            panic!()
        };
        assert_eq!(info.files, 1);
    }

    /// SB-4: a zip that a restore is reading is never rotated away.
    #[test]
    fn rotation_skips_a_zip_being_restored() {
        let r = rig();
        for i in 0..4u64 {
            touch(&r.saves.join("a.sav"), &format!("v{i}"));
            run(&r, 1_800_000_000 + i * 60, 10, false);
        }
        let oldest = list(&r.dir).last().unwrap().path.clone();
        {
            let _guard = RestoreGuard::new(&oldest);
            rotate(&r.dir, 1);
            assert!(oldest.exists());
            assert_eq!(list(&r.dir).len(), 2, "the newest and the protected one");
        }
        rotate(&r.dir, 1);
        assert!(!oldest.exists());
    }
}
