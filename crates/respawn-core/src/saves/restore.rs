//! Restore a backup zip. Safety rules, in the order they apply:
//!
//! 1. never while the game runs;
//! 2. the zip must sit in the game's own backup folder and be a backup of this game;
//! 3. every destination in `manifest.json` must be an absolute path without `..` that one of
//!    the game's current save patterns covers, and every entry name must be `files/<digits>`:
//!    a doctored zip (the folder may be cloud-synced) cannot write anywhere else;
//! 4. a "before restore" backup of what is on disk now is made first, and every destination
//!    that exists must be in it; if it cannot be made, or lacks one (locked, over a size cap,
//!    behind a link, past the walk budget), nothing is restored. That backup is not rotated,
//!    so the zip being restored cannot be deleted by it;
//! 5. each file is written to a temporary name next to its destination, its MD5 checked, then
//!    renamed over the destination. Nothing is deleted.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use md5::{Digest, Md5};
use zip::ZipArchive;

use super::SavesError;
use super::backup::{
    BackupInfo, BackupKind, BackupManifest, BackupOutcome, BackupRequest, FileRecord, RestoreGuard,
    backup_with, hex, read_manifest,
};
use super::resolve::{covers, is_absolute_path_text, scan, text};

pub struct RestoreRequest<'a> {
    pub game_id: &'a str,
    pub title: &'a str,
    /// The backup to restore.
    pub zip: &'a Path,
    /// `<backup root>/<safe game id>`.
    pub dir: &'a Path,
    /// The game's save patterns right now (manifest, manual paths).
    pub patterns: &'a [String],
    pub install_dir: Option<&'a Path>,
    pub game_running: bool,
    pub now: u64,
    pub utc_offset: i64,
    pub keep: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RestoreReport {
    pub restored: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, String)>,
    /// The safety copy made first; `None` when no save file existed.
    pub before_restore: Option<BackupInfo>,
}

fn is_entry_name(s: &str) -> bool {
    s.strip_prefix("files/")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Checks everything that can be checked before touching the disk.
pub fn validate(m: &BackupManifest, game_id: &str, patterns: &[String]) -> Result<(), SavesError> {
    if m.game != game_id {
        return Err(SavesError::Unsafe(format!(
            "backup is for {}, not {game_id}",
            m.game
        )));
    }
    for f in &m.files {
        let p = Path::new(&f.path);
        if !is_entry_name(&f.entry) {
            return Err(SavesError::Unsafe(format!("bad entry name {}", f.entry)));
        }
        if !is_absolute_path_text(&f.path) {
            return Err(SavesError::Unsafe(format!(
                "not an absolute path: {}",
                f.path
            )));
        }
        if p.components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
            || f.path.split(['/', '\\']).any(|c| c == ".." || c == ".")
        {
            return Err(SavesError::Unsafe(format!("path escapes: {}", f.path)));
        }
        if !patterns.iter().any(|pat| covers(pat, p)) {
            return Err(SavesError::Unsafe(format!(
                "not one of the game's save locations: {}",
                f.path
            )));
        }
    }
    Ok(())
}

fn write_one(z: &mut ZipArchive<File>, rec: &FileRecord) -> Result<(), String> {
    let dest = PathBuf::from(&rec.path);
    if dest.is_dir() {
        return Err("a folder is in the way".into());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(".respawn-part");
    let tmp = dest.with_file_name(name);
    let result = (|| -> Result<(), String> {
        let mut src = z.by_name(&rec.entry).map_err(|e| e.to_string())?;
        let mut out = File::create(&tmp).map_err(|e| e.to_string())?;
        let mut h = Md5::new();
        let mut size = 0u64;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = src.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            size += n as u64;
        }
        out.sync_all().map_err(|e| e.to_string())?;
        if size != rec.size || hex(&h.finalize()) != rec.md5 {
            return Err("the backup is damaged (checksum differs)".into());
        }
        drop(out);
        fs::rename(&tmp, &dest).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn key(p: &Path) -> String {
    text(p).to_lowercase()
}

/// The files restore would overwrite: destinations that exist now (a folder is left alone).
fn existing_targets(m: &BackupManifest) -> Vec<PathBuf> {
    m.files
        .iter()
        .map(|f| PathBuf::from(&f.path))
        .filter(|p| fs::symlink_metadata(p).is_ok_and(|md| !md.is_dir()))
        .collect()
}

fn not_in_safety_copy(p: &Path) -> SavesError {
    SavesError::Unsafe(format!(
        "{} cannot be saved first (locked, too large or behind a link), so nothing was restored",
        p.display()
    ))
}

pub fn restore(req: &RestoreRequest) -> Result<RestoreReport, SavesError> {
    if req.game_running {
        return Err(SavesError::GameRunning);
    }
    let in_dir = req.zip.parent().is_some_and(|p| p == req.dir)
        && req.zip.extension().is_some_and(|e| e == "zip");
    if !in_dir {
        return Err(SavesError::Unsafe(format!(
            "{} is not in this game's backup folder",
            req.zip.display()
        )));
    }
    let manifest = read_manifest(req.zip)?;
    validate(&manifest, req.game_id, req.patterns)?;
    let _guard = RestoreGuard::new(req.zip);
    let mut z = ZipArchive::new(File::open(req.zip)?)?;
    for f in &manifest.files {
        z.by_name(&f.entry)?;
    }

    // Safety copy of what is on disk now. Every file that restore would overwrite must be in
    // it, or the old version would be gone for good.
    let now_scan = scan(req.patterns, req.install_dir);
    let targets = existing_targets(&manifest);
    let in_scan: HashSet<String> = now_scan.files.iter().map(|f| key(&f.path)).collect();
    if let Some(p) = targets.iter().find(|p| !in_scan.contains(&key(p))) {
        return Err(not_in_safety_copy(p));
    }
    let before = backup_with(
        &BackupRequest {
            game_id: req.game_id,
            title: req.title,
            scan: &now_scan,
            dir: req.dir,
            now: req.now,
            utc_offset: req.utc_offset,
            keep: req.keep,
            kind: BackupKind::BeforeRestore,
            force: true,
        },
        false,
    )?;
    let before_restore = match before {
        BackupOutcome::Created(info) => {
            // `write_zip` leaves out a file it cannot open: check what really went in.
            let saved: HashSet<String> = read_manifest(&info.path)?
                .files
                .iter()
                .map(|f| key(Path::new(&f.path)))
                .collect();
            if let Some(p) = targets.iter().find(|p| !saved.contains(&key(p))) {
                // Our own, incomplete copy: nothing is touched, so it goes too.
                let _ = fs::remove_file(&info.path);
                return Err(not_in_safety_copy(p));
            }
            Some(info)
        }
        BackupOutcome::NothingToBackUp => {
            if let Some(p) = targets.first() {
                return Err(not_in_safety_copy(p));
            }
            None
        }
        BackupOutcome::TooLarge | BackupOutcome::Unchanged => return Err(SavesError::TooLarge),
    };

    let mut report = RestoreReport {
        before_restore,
        ..RestoreReport::default()
    };
    for rec in &manifest.files {
        match write_one(&mut z, rec) {
            Ok(()) => report.restored.push(PathBuf::from(&rec.path)),
            Err(e) => report.failed.push((PathBuf::from(&rec.path), e)),
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::super::backup::{backup, list, md5_file};
    use super::*;
    use std::io::Write;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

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
        patterns: Vec<String>,
    }

    fn rig() -> Rig {
        let d = tempfile::tempdir().unwrap();
        let saves = d.path().join("saves");
        touch(&saves.join("a.sav"), "alpha");
        touch(&saves.join("sub/b.sav"), "bravo");
        let patterns = vec![pat(&saves)];
        Rig {
            dir: d.path().join("backups/steam_1"),
            saves,
            patterns,
            _d: d,
        }
    }

    fn make(r: &Rig, now: u64) -> BackupInfo {
        let sc = scan(&r.patterns, None);
        match backup(&BackupRequest {
            game_id: "steam:1",
            title: "G",
            scan: &sc,
            dir: &r.dir,
            now,
            utc_offset: 0,
            keep: 10,
            kind: BackupKind::Auto,
            force: true,
        })
        .unwrap()
        {
            BackupOutcome::Created(i) => i,
            o => panic!("{o:?}"),
        }
    }

    fn req<'a>(r: &'a Rig, zip: &'a Path, running: bool, now: u64) -> RestoreRequest<'a> {
        RestoreRequest {
            game_id: "steam:1",
            title: "G",
            zip,
            dir: &r.dir,
            patterns: &r.patterns,
            install_dir: None,
            game_running: running,
            now,
            utc_offset: 0,
            keep: 10,
        }
    }

    #[test]
    fn round_trip_restores_the_same_bytes_and_makes_a_before_restore_copy() {
        let r = rig();
        let want_a = md5_file(&r.saves.join("a.sav")).unwrap();
        let want_b = md5_file(&r.saves.join("sub/b.sav")).unwrap();
        let info = make(&r, 1000);
        // The game goes on: one file changes, one is deleted, an unrelated one appears.
        touch(&r.saves.join("a.sav"), "ruined");
        fs::remove_file(r.saves.join("sub/b.sav")).unwrap();
        touch(&r.saves.join("new.sav"), "keep me");
        let report = restore(&req(&r, &info.path, false, 2000)).unwrap();
        assert_eq!(report.restored.len(), 2);
        assert!(report.failed.is_empty());
        assert_eq!(md5_file(&r.saves.join("a.sav")).unwrap(), want_a);
        assert_eq!(md5_file(&r.saves.join("sub/b.sav")).unwrap(), want_b);
        // Nothing deleted.
        assert_eq!(
            fs::read_to_string(r.saves.join("new.sav")).unwrap(),
            "keep me"
        );
        // The ruined state is kept as a before-restore backup.
        let before = report.before_restore.unwrap();
        assert_eq!(before.kind, BackupKind::BeforeRestore);
        assert!(before.name.ends_with("_before-restore.zip"));
        let m = read_manifest(&before.path).unwrap();
        assert!(
            m.files
                .iter()
                .any(|f| f.md5 == md5_file(&r.saves.join("new.sav")).unwrap())
        );
        assert_eq!(list(&r.dir).len(), 2);
        // No temporary files left.
        assert!(!r.saves.join("a.sav.respawn-part").exists());
        // The before-restore copy can be restored too (and does not count against `keep`).
        let report = restore(&req(&r, &before.path, false, 3000)).unwrap();
        assert_eq!(fs::read_to_string(r.saves.join("a.sav")).unwrap(), "ruined");
        assert!(report.failed.is_empty());
    }

    #[test]
    fn restore_is_refused_while_the_game_runs() {
        let r = rig();
        let info = make(&r, 1000);
        touch(&r.saves.join("a.sav"), "changed");
        let err = restore(&req(&r, &info.path, true, 2000)).unwrap_err();
        assert!(matches!(err, SavesError::GameRunning));
        assert_eq!(
            fs::read_to_string(r.saves.join("a.sav")).unwrap(),
            "changed"
        );
        assert_eq!(list(&r.dir).len(), 1, "no before-restore copy either");
    }

    #[test]
    fn restore_works_when_the_save_folder_is_gone() {
        let r = rig();
        let info = make(&r, 1000);
        fs::remove_dir_all(&r.saves).unwrap();
        let report = restore(&req(&r, &info.path, false, 2000)).unwrap();
        assert_eq!(report.restored.len(), 2);
        assert!(report.before_restore.is_none());
        assert_eq!(fs::read_to_string(r.saves.join("a.sav")).unwrap(), "alpha");
    }

    /// A zip with a doctored manifest.json.
    fn forge(r: &Rig, name: &str, rec: FileRecord, game: &str) -> PathBuf {
        let path = r.dir.join(name);
        let mut z = ZipWriter::new(File::create(&path).unwrap());
        let o = SimpleFileOptions::default();
        z.start_file("files/000000", o).unwrap();
        z.write_all(b"evil").unwrap();
        let m = BackupManifest {
            version: 1,
            game: game.into(),
            title: "G".into(),
            created: 1,
            kind: BackupKind::Auto,
            files: vec![rec],
        };
        z.start_file("manifest.json", o).unwrap();
        z.write_all(&serde_json::to_vec(&m).unwrap()).unwrap();
        z.finish().unwrap();
        path
    }

    fn rec(path: &str, entry: &str) -> FileRecord {
        FileRecord {
            path: path.into(),
            entry: entry.into(),
            size: 4,
            md5: hex(&Md5::digest(b"evil")),
            mtime: 1,
        }
    }

    #[test]
    fn doctored_zips_are_refused_before_anything_is_written() {
        let r = rig();
        fs::create_dir_all(&r.dir).unwrap();
        let outside = r.saves.parent().unwrap().join("outside.txt");
        let inside = pat(&r.saves.join("a.sav"));
        let traversal = format!("{}/../outside.txt", pat(&r.saves));
        let cases = [
            ("zip-slip.zip", rec(&traversal, "files/000000"), "steam:1"),
            ("abs.zip", rec(&pat(&outside), "files/000000"), "steam:1"),
            ("rel.zip", rec("relative/a.sav", "files/000000"), "steam:1"),
            ("entry.zip", rec(&inside, "../../evil"), "steam:1"),
            ("entry2.zip", rec(&inside, "files/0/../1"), "steam:1"),
            ("game.zip", rec(&inside, "files/000000"), "steam:2"),
        ];
        for (name, rec, game) in cases {
            let zip = forge(&r, name, rec, game);
            let err = restore(&req(&r, &zip, false, 5)).unwrap_err();
            assert!(matches!(err, SavesError::Unsafe(_)), "{name}: {err}");
        }
        assert!(!outside.exists());
        assert_eq!(fs::read_to_string(r.saves.join("a.sav")).unwrap(), "alpha");
        // A zip from anywhere else is refused, even a good one.
        let info = make(&r, 10);
        let moved = r.saves.join("copy.zip");
        fs::copy(&info.path, &moved).unwrap();
        assert!(matches!(
            restore(&req(&r, &moved, false, 20)).unwrap_err(),
            SavesError::Unsafe(_)
        ));
        // A well-formed forged record that is inside the patterns is accepted by design but a
        // wrong checksum is caught and reported per file.
        let mut bad = rec(&inside, "files/000000");
        bad.md5 = "0".repeat(32);
        let zip = forge(&r, "sum.zip", bad, "steam:1");
        let report = restore(&req(&r, &zip, false, 30)).unwrap();
        assert_eq!(report.failed.len(), 1);
        assert_eq!(fs::read_to_string(r.saves.join("a.sav")).unwrap(), "alpha");
        assert!(!r.saves.join("a.sav.respawn-part").exists());
    }

    #[cfg(unix)]
    fn lock(p: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(p, fs::Permissions::from_mode(0o000)).unwrap();
    }

    #[cfg(unix)]
    fn unlock(p: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(p, fs::Permissions::from_mode(0o644)).unwrap();
    }

    /// SB-1: a file that cannot be opened is left out of the safety copy; restore must not
    /// overwrite it then.
    #[cfg(unix)]
    #[test]
    fn restore_aborts_when_the_safety_copy_would_miss_a_file() {
        let r = rig();
        let info = make(&r, 1000);
        touch(&r.saves.join("sub/b.sav"), "bravo, played on");
        let a = r.saves.join("a.sav");
        fs::write(&a, "alpha, played on").unwrap();
        lock(&a); // open by Steam Cloud, antivirus, OneDrive...
        if File::open(&a).is_ok() {
            unlock(&a);
            return; // running as root: the lock does nothing
        }
        let err = restore(&req(&r, &info.path, false, 2000)).unwrap_err();
        unlock(&a);
        let SavesError::Unsafe(msg) = &err else {
            panic!("{err}");
        };
        assert!(msg.contains("a.sav"), "names the file: {msg}");
        // Nothing was touched, and no safety copy was left behind.
        assert_eq!(fs::read_to_string(&a).unwrap(), "alpha, played on");
        assert_eq!(
            fs::read_to_string(r.saves.join("sub/b.sav")).unwrap(),
            "bravo, played on"
        );
        assert_eq!(list(&r.dir).len(), 1);
    }

    /// SB-1: every file locked: the safety copy comes out empty (`NothingToBackUp`) although
    /// files exist.
    #[cfg(unix)]
    #[test]
    fn restore_aborts_when_nothing_could_be_saved_but_files_exist() {
        let r = rig();
        let info = make(&r, 1000);
        let (a, b) = (r.saves.join("a.sav"), r.saves.join("sub/b.sav"));
        lock(&a);
        lock(&b);
        let locked = File::open(&a).is_err();
        let res = restore(&req(&r, &info.path, false, 2000));
        unlock(&a);
        unlock(&b);
        if !locked {
            return;
        }
        assert!(matches!(res.unwrap_err(), SavesError::Unsafe(_)));
        assert_eq!(fs::read_to_string(&a).unwrap(), "alpha");
        assert_eq!(list(&r.dir).len(), 1);
    }

    /// SB-1: a save folder behind a link is not scanned, yet restore would write through it.
    #[cfg(unix)]
    #[test]
    fn restore_aborts_when_a_target_sits_behind_a_symlink() {
        let r = rig();
        let info = make(&r, 1000);
        let elsewhere = r.saves.parent().unwrap().join("elsewhere");
        fs::rename(r.saves.join("sub"), &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, r.saves.join("sub")).unwrap();
        touch(&elsewhere.join("b.sav"), "bravo, played on");
        let err = restore(&req(&r, &info.path, false, 2000)).unwrap_err();
        assert!(matches!(err, SavesError::Unsafe(_)), "{err}");
        assert_eq!(
            fs::read_to_string(elsewhere.join("b.sav")).unwrap(),
            "bravo, played on"
        );
        assert_eq!(fs::read_to_string(r.saves.join("a.sav")).unwrap(), "alpha");
    }

    /// SB-4: restoring the oldest of three safety copies must not make it the fourth and
    /// rotate it away.
    #[test]
    fn restore_never_deletes_the_zip_it_restores() {
        let r = rig();
        let mut zips = Vec::new();
        for (i, t) in [1000u64, 1001, 1002].into_iter().enumerate() {
            touch(&r.saves.join("a.sav"), &format!("v{i}"));
            let sc = scan(&r.patterns, None);
            let BackupOutcome::Created(info) = backup(&BackupRequest {
                game_id: "steam:1",
                title: "G",
                scan: &sc,
                dir: &r.dir,
                now: t,
                utc_offset: 0,
                keep: 10,
                kind: BackupKind::BeforeRestore,
                force: true,
            })
            .unwrap() else {
                panic!()
            };
            zips.push(info);
        }
        assert_eq!(list(&r.dir).len(), 3);
        touch(&r.saves.join("a.sav"), "now");
        let oldest = &zips[0].path;
        let report = restore(&req(&r, oldest, false, 2000)).unwrap();
        assert!(report.failed.is_empty());
        assert!(oldest.exists(), "the restored zip is still there");
        assert_eq!(fs::read_to_string(r.saves.join("a.sav")).unwrap(), "v0");
        // The new safety copy is kept as well: restore does not rotate.
        assert!(report.before_restore.unwrap().path.exists());
        assert_eq!(list(&r.dir).len(), 4);
    }

    /// SB-5: `C:Users\..` is relative to the current folder of drive C:.
    #[test]
    fn drive_relative_manifest_paths_are_refused() {
        let m = |path: &str| BackupManifest {
            version: 1,
            game: "steam:1".into(),
            title: "G".into(),
            created: 1,
            kind: BackupKind::Auto,
            files: vec![rec(path, "files/000000")],
        };
        let pats = vec!["C:/Users/u/Saves".to_string()];
        assert!(validate(&m("C:/Users/u/Saves/a.sav"), "steam:1", &pats).is_ok());
        assert!(validate(&m(r"c:\Users\u\Saves\a.sav"), "steam:1", &pats).is_ok());
        for bad in [r"C:Users\u\Saves\a.sav", "C:Users/u/Saves/a.sav", "C:a.sav"] {
            let err = validate(&m(bad), "steam:1", &pats).unwrap_err();
            assert!(matches!(err, SavesError::Unsafe(_)), "{bad}");
        }
    }

    /// SB-3: a Unity path through `..` is recorded without it, so restore accepts it.
    #[test]
    fn backup_of_a_path_with_dotdot_in_its_template_restores() {
        use super::super::resolve::{SaveEnv, expand};
        use crate::saves::manifest::{Entry, test_game};
        let d = tempfile::tempdir().unwrap();
        let low = d.path().join("home/AppData/LocalLow/Studio/G");
        touch(&low.join("slot.sav"), "unity");
        let env = SaveEnv {
            win_local_app_data: Some(d.path().join("home/AppData/Local")),
            ..SaveEnv::default()
        };
        let game = test_game(crate::model::Source::Steam, "1", "G");
        let patterns = expand(
            "<winLocalAppData>/../LocalLow/Studio/G",
            &game,
            &Entry::default(),
            &env,
        );
        assert_eq!(patterns.len(), 1);
        assert!(!patterns[0].contains(".."), "{patterns:?}");
        let r = Rig {
            dir: d.path().join("backups/steam_1"),
            saves: low.clone(),
            patterns,
            _d: d,
        };
        let info = make(&r, 1000);
        fs::write(low.join("slot.sav"), "ruined").unwrap();
        let report = restore(&req(&r, &info.path, false, 2000)).unwrap();
        assert!(report.failed.is_empty());
        assert_eq!(fs::read_to_string(low.join("slot.sav")).unwrap(), "unity");
    }
}
