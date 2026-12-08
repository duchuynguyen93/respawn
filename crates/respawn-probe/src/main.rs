//! `respawn-probe`: prints what Windows and the game stores say about the things Respawn is
//! unsure of, so the answers can be checked on a real PC. Read-only, except `--set-default`.
//!
//! ```text
//! respawn-probe                      report
//! respawn-probe --set-default <id>   also switch the default audio device, then switch back
//! ```
//! Writes `respawn-probe-<unix time>.txt` next to the exe and prints the same text. User names
//! in paths are replaced with `<user>`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use respawn_core::audio::{AudioAction, AudioBackend, AudioState, Flow};
use respawn_core::model::{Game, Source};
use respawn_core::pathutil::{is_within, path_components};
use respawn_core::platform::Platform;
use respawn_core::scan::ScanOutcome;
use respawn_core::scan::steam::parse_library_folders;
use respawn_core::store::Settings;
use respawn_win::{WinPlatform, locate, redact};

const LIBRARY_CACHE_LISTING: usize = 50;
const LIBRARY_CACHE_CHILDREN: usize = 6;
const GAMES_LISTED_PER_SOURCE: usize = 40;
const LIBRARY_FOLDERS_FILES: &[&str] =
    &["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"];
const SET_DEFAULT_PAUSE: Duration = Duration::from_secs(3);

/// Report text; user names are redacted on the way in.
#[derive(Default)]
struct Report {
    text: String,
}

impl Report {
    fn line(&mut self, s: impl AsRef<str>) {
        let clean = redact::user_name(s.as_ref());
        println!("{clean}");
        let _ = writeln!(self.text, "{clean}");
    }

    fn section(&mut self, title: &str) {
        self.line("");
        self.line(format!("== {title} =="));
    }
}

fn display(p: &Path) -> String {
    p.display().to_string()
}

fn sorted_entries(dir: &Path) -> Option<Vec<(String, bool)>> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| {
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            (e.file_name().to_string_lossy().into_owned(), is_dir)
        })
        .collect();
    v.sort();
    Some(v)
}

fn report_steam(r: &mut Report, root: Option<&Path>) {
    r.section("Steam");
    let Some(root) = root else {
        r.line("steam_root: not found");
        return;
    };
    r.line(format!("steam_root: {}", display(root)));

    let cache = root.join("appcache").join("librarycache");
    match sorted_entries(&cache) {
        None => r.line(format!("{}: cannot read", display(&cache))),
        Some(entries) => {
            r.line(format!(
                "{}: {} entries, first {LIBRARY_CACHE_LISTING}:",
                display(&cache),
                entries.len()
            ));
            for (name, is_dir) in entries.iter().take(LIBRARY_CACHE_LISTING) {
                if *is_dir {
                    r.line(format!("  {name}\\"));
                    if let Some(children) = sorted_entries(&cache.join(name)) {
                        for (c, c_dir) in children.iter().take(LIBRARY_CACHE_CHILDREN) {
                            r.line(format!("      {c}{}", if *c_dir { "\\" } else { "" }));
                        }
                        if children.len() > LIBRARY_CACHE_CHILDREN {
                            r.line(format!(
                                "      ... {} more",
                                children.len() - LIBRARY_CACHE_CHILDREN
                            ));
                        }
                    }
                } else {
                    r.line(format!("  {name}"));
                }
            }
        }
    }

    let mut libraries = vec![root.to_path_buf()];
    for rel in LIBRARY_FOLDERS_FILES {
        if let Ok(text) = std::fs::read_to_string(root.join(rel)) {
            r.line(format!("libraryfolders: {rel}"));
            libraries.extend(parse_library_folders(&text));
            break;
        }
    }
    for lib in &libraries {
        let steamapps = lib.join("steamapps");
        let count = std::fs::read_dir(&steamapps).ok().map(|rd| {
            rd.flatten()
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().to_lowercase();
                    n.starts_with("appmanifest_") && n.ends_with(".acf")
                })
                .count()
        });
        match count {
            Some(n) => r.line(format!("library {}: {n} appmanifest files", display(lib))),
            None => r.line(format!("library {}: steamapps not readable", display(lib))),
        }
    }
}

fn report_scan(r: &mut Report, outcomes: &[ScanOutcome]) -> Vec<Game> {
    r.section("Scan");
    let mut all = Vec::new();
    for source in [Source::Steam, Source::Epic, Source::Gog] {
        let games: Vec<&Game> = outcomes
            .iter()
            .flat_map(|o| o.games.iter())
            .filter(|g| g.source == source)
            .collect();
        r.line(format!("{}: {} games", source.label(), games.len()));
        for g in games.iter().take(GAMES_LISTED_PER_SOURCE) {
            let exe = g.exe.as_deref().map(display).unwrap_or_else(|| "-".into());
            let cover = match (&g.cover.local, &g.cover.remote) {
                (Some(p), _) => format!("local {}", display(p)),
                (None, Some(u)) => format!("remote {u}"),
                (None, None) => "none".into(),
            };
            r.line(format!(
                "  {} | {} | exe {exe} | cover {cover}",
                g.id.as_str(),
                g.title
            ));
        }
        if games.len() > GAMES_LISTED_PER_SOURCE {
            r.line(format!(
                "  ... {} more",
                games.len() - GAMES_LISTED_PER_SOURCE
            ));
        }
        all.extend(games.into_iter().cloned());
    }
    for w in outcomes.iter().flat_map(|o| &o.warnings) {
        r.line(format!("warning: {w}"));
    }
    all
}

fn report_epic(r: &mut Report) {
    r.section("Epic");
    let Some(dir) = locate::epic_manifest_dir() else {
        r.line("manifest dir: not found");
        return;
    };
    r.line(format!("manifest dir: {}", display(&dir)));
    let first = sorted_entries(&dir).and_then(|v| {
        v.into_iter()
            .find(|(n, d)| !d && n.to_lowercase().ends_with(".item"))
    });
    match first {
        None => r.line("no .item files"),
        Some((name, _)) => {
            r.line(format!("first manifest {name}:"));
            match std::fs::read_to_string(dir.join(&name)) {
                Ok(text) => r.line(text),
                Err(e) => r.line(format!("cannot read: {e}")),
            }
        }
    }
}

fn report_gog(r: &mut Report) {
    r.section("GOG");
    let entries = locate::gog_entries();
    r.line(format!("uninstall entries in total: {}", entries.len()));
    for e in entries.iter().filter(|e| {
        e.publisher
            .as_deref()
            .is_some_and(|p| p.to_lowercase().contains("gog"))
            || e.key_name.ends_with("_is1")
                && e.key_name
                    .trim_end_matches("_is1")
                    .chars()
                    .all(|c| c.is_ascii_digit())
    }) {
        r.line(format!(
            "  key {} | publisher {} | name {} | location {}",
            e.key_name,
            e.publisher.as_deref().unwrap_or("-"),
            e.display_name.as_deref().unwrap_or("-"),
            e.install_location
                .as_deref()
                .map(display)
                .unwrap_or_else(|| "-".into()),
        ));
    }
}

fn flow_name(f: Flow) -> &'static str {
    match f {
        Flow::Render => "render",
        Flow::Capture => "capture",
    }
}

fn report_audio(r: &mut Report, audio: &mut dyn AudioBackend) -> Option<AudioState> {
    r.section("Audio");
    match audio.state() {
        Err(e) => {
            r.line(format!("audio state failed: {e}"));
            None
        }
        Ok(state) => {
            r.line(format!("devices: {}", state.devices.len()));
            for d in &state.devices {
                r.line(format!(
                    "  [{}]{} {} | id {}",
                    flow_name(d.flow),
                    if d.is_default { " (default)" } else { "" },
                    d.name,
                    d.id
                ));
            }
            r.line(format!("sessions: {}", state.sessions.len()));
            for s in &state.sessions {
                r.line(format!(
                    "  pid {} | {} | \"{}\" | vol {:.2}{} | device {}",
                    s.pid,
                    s.exe_name,
                    s.display_name,
                    s.volume,
                    if s.muted { " muted" } else { "" },
                    s.device_id
                ));
            }
            Some(state)
        }
    }
}

fn report_processes(r: &mut Report, platform: &WinPlatform, games: &[Game]) {
    r.section("Processes");
    let procs = platform.processes();
    r.line(format!("readable processes: {}", procs.len()));
    let mut hits = 0;
    for p in &procs {
        let pc = path_components(&p.exe);
        for g in games {
            let by_exe = g.exe.as_deref().is_some_and(|e| path_components(e) == pc);
            let by_dir = g
                .install_dir
                .as_deref()
                .is_some_and(|d| is_within(&pc, &path_components(d)));
            if by_exe || by_dir {
                hits += 1;
                r.line(format!(
                    "  pid {} | {} | game {} ({})",
                    p.pid,
                    display(&p.exe),
                    g.title,
                    if by_exe {
                        "exe match"
                    } else {
                        "inside install dir"
                    }
                ));
            }
        }
    }
    if hits == 0 {
        r.line("no running process belongs to a scanned game");
    }
}

/// Switches the default device of its kind, waits, and switches back.
fn set_default_roundtrip(r: &mut Report, audio: &mut dyn AudioBackend, id: &str) {
    r.section(&format!("--set-default {id}"));
    let Ok(before) = audio.state() else {
        r.line("cannot read audio state, nothing changed");
        return;
    };
    let Some(target) = before.devices.iter().find(|d| d.id == id) else {
        r.line("no active device with that id (use an id from the list above)");
        return;
    };
    let flow = target.flow;
    let Some(original) = before.default_device(flow).map(|d| d.id.clone()) else {
        r.line("no current default for that kind of device, nothing changed");
        return;
    };
    r.line(format!(
        "{} default: {} -> {}",
        flow_name(flow),
        original,
        id
    ));
    let set = |audio: &mut dyn AudioBackend, device_id: &str| {
        audio.apply(&AudioAction::SetDefault {
            device_id: device_id.to_string(),
            flow,
        })
    };
    if let Err(e) = set(audio, id) {
        r.line(format!("switch failed: {e}"));
        return;
    }
    let now = audio
        .state()
        .ok()
        .and_then(|s| s.default_device(flow).map(|d| d.id.clone()));
    r.line(format!(
        "after switch the default is {}",
        now.as_deref().unwrap_or("unknown")
    ));
    r.line(format!(
        "waiting {} s, then switching back",
        SET_DEFAULT_PAUSE.as_secs()
    ));
    std::thread::sleep(SET_DEFAULT_PAUSE);
    match set(audio, &original) {
        Ok(()) => r.line("restored"),
        Err(e) => r.line(format!(
            "RESTORE FAILED: {e} (set the device back in Windows sound settings)"
        )),
    }
}

fn output_path(stamp: u64) -> PathBuf {
    let name = format!("respawn-probe-{stamp}.txt");
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.join(&name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

fn parse_args() -> Result<Option<String>, String> {
    let mut args = std::env::args().skip(1);
    let mut set_default = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--set-default" => {
                set_default = Some(args.next().ok_or("--set-default needs a device id")?);
            }
            "-h" | "--help" => {
                println!("respawn-probe [--set-default <audio device id>]");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(set_default)
}

fn main() {
    respawn_win::attach_parent_console();
    respawn_win::set_dpi_awareness();
    let set_default = match parse_args() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut r = Report::default();
    let platform = WinPlatform::new();

    r.line(format!("respawn-probe {}", env!("CARGO_PKG_VERSION")));
    r.line(format!("unix time: {stamp}"));
    r.line(format!("windows: {}", locate::windows_version()));
    r.line(format!("utc offset: {} s", platform.utc_offset_secs()));
    r.line(format!("data dir: {}", display(&platform.data_dir())));

    let settings = Settings::default();
    let steam_root = settings.steam_root.clone().or_else(locate::steam_root);
    report_steam(&mut r, steam_root.as_deref());
    let games = report_scan(&mut r, &platform.scan(&settings));
    report_epic(&mut r);
    report_gog(&mut r);
    let mut audio = platform.audio();
    report_audio(&mut r, audio.as_mut());
    report_processes(&mut r, &platform, &games);
    if let Some(id) = set_default {
        set_default_roundtrip(&mut r, audio.as_mut(), &id);
    }

    let path = output_path(stamp);
    match std::fs::write(&path, &r.text) {
        Ok(()) => r.line(format!("\nReport saved to {}", display(&path))),
        Err(e) => r.line(format!("\nCannot write {}: {e}", display(&path))),
    }
}
