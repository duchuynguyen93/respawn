//! `respawn-probe`: prints what Windows and the game stores say about the things Respawn is
//! unsure of, so the answers can be checked on a real PC. Read-only, except `--set-default`.
//!
//! ```text
//! respawn-probe                      report
//! respawn-probe --set-default <id>   also switch the default audio device, then switch back
//! respawn-probe --hdr <id> on|off    also set HDR on a display (id from the list), then restore
//! respawn-probe --power <guid>       also activate a power plan, then restore
//! respawn-probe --gacha-sync <game>  also run one Gacha history sync (hk4e, hkrpg or nap) into
//!                                    a `respawn-probe-gacha` folder next to the exe
//! respawn-probe --hoyolab-test       also ask HoYoLAB (accounts, real-time note, check-in status;
//!                                    never signs in) with each request variant, cookie from the
//!                                    environment variable RESPAWN_HOYOLAB_COOKIE (not stored)
//! respawn-probe --saves-test [file] also look up where the library's games keep their saves
//!                                    (Ludusavi manifest, downloaded into a `respawn-probe-saves`
//!                                    folder next to the exe, or read from `file`; with no games
//!                                    found the mock library is used). Prints the manifest parse
//!                                    time, the paths, file counts and sizes found; copies nothing
//! ```
//! Writes `respawn-probe-<unix time>.txt` next to the exe and prints the same text. User names
//! in paths are replaced with `<user>`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use respawn_core::audio::{AudioAction, AudioBackend, AudioState, Flow};
use respawn_core::gacha::locate::{InstallSource, Sources};
use respawn_core::gacha::{self, GAMES, GachaGame, GachaStore, UreqHttp};
use respawn_core::gamemode::{SysAction, SysState, SystemBackend};
use respawn_core::hoyolab::{self, Variant};
use respawn_core::model::{Game, Source};
use respawn_core::pathutil::{is_within, path_components};
use respawn_core::platform::Platform;
use respawn_core::scan::ScanOutcome;
use respawn_core::scan::battlenet::{client_exe_from_entries, parse_uid, scan_battlenet};
use respawn_core::scan::steam::parse_library_folders;
use respawn_core::store::Settings;
use respawn_win::{WinPlatform, locate, redact, system};

const LIBRARY_CACHE_LISTING: usize = 50;
const LIBRARY_CACHE_CHILDREN: usize = 6;
const GAMES_LISTED_PER_SOURCE: usize = 40;
const LIBRARY_FOLDERS_FILES: &[&str] =
    &["steamapps/libraryfolders.vdf", "config/libraryfolders.vdf"];
const SET_DEFAULT_PAUSE: Duration = Duration::from_secs(3);
const SYSTEM_PAUSE: Duration = Duration::from_secs(5);
const WINDOW_EXES_LISTED: usize = 20;

/// Report text; user names are redacted on the way in.
#[derive(Default)]
struct Report {
    text: String,
}

impl Report {
    fn line(&mut self, s: impl AsRef<str>) {
        // The history URL and the HoYoLAB cookie are secrets: nothing leaves this function with
        // an authkey or a cookie value in it.
        let clean = redact::user_name(&hoyolab::redact(&gacha::redact(s.as_ref())));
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
    for source in [
        Source::Steam,
        Source::Epic,
        Source::Gog,
        Source::Ubisoft,
        Source::Battlenet,
    ] {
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
    let entries = locate::uninstall_entries();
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

fn report_ubisoft(r: &mut Report) {
    r.section("Ubisoft");
    let entries = locate::ubisoft_entries();
    r.line(format!("installs: {}", entries.len()));
    for e in &entries {
        r.line(format!(
            "  id {} | dir {} | exists {}",
            e.id,
            display(&e.install_dir),
            e.install_dir.is_dir()
        ));
    }
}

fn report_battlenet(r: &mut Report) {
    r.section("Battle.net");
    let entries = locate::uninstall_entries();
    let client = client_exe_from_entries(&entries);
    r.line(format!(
        "client exe: {}",
        client.as_deref().map(display).unwrap_or_else(|| "-".into())
    ));
    for e in entries.iter().filter(|e| {
        e.uninstall_string
            .as_deref()
            .is_some_and(|u| u.contains("Battle.net"))
            || e.display_name.as_deref() == Some("Battle.net")
    }) {
        let uid = e.uninstall_string.as_deref().and_then(parse_uid);
        r.line(format!(
            "  key {} | name {} | uid {} | location {}",
            e.key_name,
            e.display_name.as_deref().unwrap_or("-"),
            uid.as_deref().unwrap_or("-"),
            e.install_location
                .as_deref()
                .map(display)
                .unwrap_or_else(|| "-".into()),
        ));
    }
    let outcome = scan_battlenet(&entries, client.as_deref());
    r.line(format!("scan: {} games", outcome.games.len()));
    for g in &outcome.games {
        r.line(format!("  {} | {}", g.id.as_str(), g.title));
    }
    for w in &outcome.warnings {
        r.line(format!("warning: {w}"));
    }
}

fn report_power(r: &mut Report, state: Option<&SysState>) {
    r.section("Power plans");
    let Some(state) = state else {
        r.line("system state unavailable");
        return;
    };
    r.line(format!("plans: {}", state.power_plans.len()));
    for p in &state.power_plans {
        r.line(format!(
            "  {}{} | guid {}",
            p.name,
            if p.active { " (active)" } else { "" },
            p.guid
        ));
    }
}

fn report_displays(r: &mut Report) {
    r.section("Displays (HDR, experimental)");
    let details = system::display_details();
    r.line(format!("active displays: {}", details.len()));
    for d in &details {
        let raw = d
            .raw
            .map_or_else(|| "query failed".to_string(), |v| format!("0x{v:08x}"));
        r.line(format!(
            "  {} | id {} | raw {raw} | supported {} | enabled {}",
            d.name, d.id, d.supported, d.enabled
        ));
    }
}

fn report_windows(r: &mut Report, state: Option<&SysState>) {
    r.section("Top-level windows by exe");
    let counts = system::window_counts();
    r.line(format!(
        "exes with visible top-level windows: {}, top {WINDOW_EXES_LISTED}:",
        counts.len()
    ));
    for (exe, n) in counts.iter().take(WINDOW_EXES_LISTED) {
        r.line(format!("  {exe}: {n}"));
    }
    if let Some(state) = state {
        let with = state.processes.iter().filter(|p| p.has_window).count();
        r.line(format!(
            "processes: {} total, {with} with a window",
            state.processes.len()
        ));
    }
}

/// Sets HDR on one display, waits, restores the state it had.
fn hdr_roundtrip(r: &mut Report, sys: &mut dyn SystemBackend, id: &str, on: bool) {
    r.section(&format!("--hdr {id} {}", if on { "on" } else { "off" }));
    let Ok(before) = sys.state() else {
        r.line("cannot read system state, nothing changed");
        return;
    };
    let Some(d) = before.displays.iter().find(|d| d.id == id) else {
        r.line("no active display with that id (use an id from the list above)");
        return;
    };
    let original = d.hdr_on;
    r.line(format!("{}: HDR {original} -> {on}", d.name));
    let set = |sys: &mut dyn SystemBackend, on: bool| {
        sys.apply(&SysAction::SetHdr {
            display_id: id.to_string(),
            on,
        })
    };
    if let Err(e) = set(sys, on) {
        r.line(format!("switch failed: {e}"));
        return;
    }
    let now = sys
        .state()
        .ok()
        .and_then(|s| s.displays.iter().find(|d| d.id == id).map(|d| d.hdr_on));
    r.line(format!("after switch HDR reads {now:?}"));
    r.line(format!(
        "waiting {} s, then switching back",
        SYSTEM_PAUSE.as_secs()
    ));
    std::thread::sleep(SYSTEM_PAUSE);
    match set(sys, original) {
        Ok(()) => r.line("restored"),
        Err(e) => r.line(format!(
            "RESTORE FAILED: {e} (set HDR back in Windows display settings)"
        )),
    }
}

/// Activates a power plan, waits, restores the one that was active.
fn power_roundtrip(r: &mut Report, sys: &mut dyn SystemBackend, guid: &str) {
    r.section(&format!("--power {guid}"));
    let Ok(before) = sys.state() else {
        r.line("cannot read system state, nothing changed");
        return;
    };
    let Some(original) = before.power_plans.iter().find(|p| p.active) else {
        r.line("no active plan reported, nothing changed");
        return;
    };
    let original = original.guid.clone();
    r.line(format!("active plan: {original} -> {guid}"));
    let set = |sys: &mut dyn SystemBackend, g: &str| sys.apply(&SysAction::SetPowerPlan(g.into()));
    if let Err(e) = set(sys, guid) {
        r.line(format!("switch failed: {e}"));
        return;
    }
    let now = sys.state().ok().and_then(|s| {
        s.power_plans
            .iter()
            .find(|p| p.active)
            .map(|p| p.guid.clone())
    });
    r.line(format!("after switch the active plan is {now:?}"));
    r.line(format!(
        "waiting {} s, then switching back",
        SYSTEM_PAUSE.as_secs()
    ));
    std::thread::sleep(SYSTEM_PAUSE);
    match set(sys, &original) {
        Ok(()) => r.line("restored"),
        Err(e) => r.line(format!(
            "RESTORE FAILED: {e} (set the plan back in Windows power settings)"
        )),
    }
}

fn mtime_text(secs: u64, now: u64) -> String {
    format!("{secs} ({} s ago)", now.saturating_sub(secs))
}

/// Folder of the game as Gacha detection would find it, with what each source says.
fn gacha_install(
    r: &mut Report,
    game: &GachaGame,
    games: &[Game],
    home: Option<&Path>,
) -> Option<PathBuf> {
    r.line("registry strings that look like paths:");
    let dump = locate::gacha_registry_dump(game);
    if dump.is_empty() {
        r.line("  (none)");
    }
    for l in &dump {
        r.line(format!("  {l}"));
    }
    let hints = locate::gacha_install_hints(game);
    r.line(format!("hints for the folder search: {}", hints.len()));
    for h in &hints {
        r.line(format!("  {}", display(h)));
    }

    // Player.log: which lines name the game folder.
    match home {
        None => r.line("no home folder: Player.log not checked"),
        Some(home) => {
            for f in gacha::locate::log_files(home, game) {
                match std::fs::File::open(&f) {
                    Err(_) => r.line(format!("log {}: not there", display(&f))),
                    Ok(_) => {
                        let text = std::fs::read(&f)
                            .map(|b| {
                                String::from_utf8_lossy(&b[..b.len().min(1 << 20)]).into_owned()
                            })
                            .unwrap_or_default();
                        let hit = text
                            .lines()
                            .filter(|l| {
                                l.to_ascii_lowercase()
                                    .contains(&game.data_dir.to_ascii_lowercase())
                            })
                            .take(2)
                            .collect::<Vec<_>>();
                        r.line(format!(
                            "log {}: {} matching line(s)",
                            display(&f),
                            hit.len()
                        ));
                        for l in hit {
                            r.line(format!("  | {}", l.trim()));
                        }
                    }
                }
            }
        }
    }

    let library: Vec<PathBuf> = games
        .iter()
        .filter_map(|g| {
            let by_exe = g
                .exe
                .as_deref()
                .filter(|e| {
                    e.file_name()
                        .is_some_and(|n| game.is_game_exe(&n.to_string_lossy()))
                })
                .and_then(|e| e.parent());
            by_exe.map(Path::to_path_buf).or_else(|| {
                g.install_dir
                    .clone()
                    .filter(|d| d.join(game.data_dir).is_dir())
            })
        })
        .collect();
    r.line(format!(
        "library games with this exe or data folder: {}",
        library.len()
    ));
    let found = gacha::locate::discover(
        game,
        &Sources {
            user_dir: None,
            library: &library,
            hints: &hints,
            home,
        },
    );
    match &found {
        Some((dir, src)) => {
            let how = match src {
                InstallSource::User => "user",
                InstallSource::Library => "library",
                InstallSource::Registry => "registry",
                InstallSource::PlayerLog => "Player.log",
            };
            r.line(format!("install dir: {} (from {how})", display(dir)));
        }
        None => r.line("install dir: not found"),
    }
    found.map(|(d, _)| d)
}

/// The newest history URL of a game, described without its secret.
fn gacha_url(
    r: &mut Report,
    game: &GachaGame,
    install: &Path,
    now: u64,
) -> Option<gacha::GachaUrl> {
    let files = gacha::locate::webcache_files(install, game);
    r.line(format!("webCaches data_2 files: {}", files.len()));
    for (f, t) in &files {
        r.line(format!("  {}  mtime {}", display(f), mtime_text(*t, now)));
    }
    let (newest, _) = gacha::locate::newest_data2(install, game)?;
    match gacha::locate::read_url(&newest, game) {
        Err(e) => {
            r.line(format!("cannot read {}: {e}", display(&newest)));
            None
        }
        Ok(None) => {
            r.line("history URL: not in the newest file (open the history page in the game)");
            None
        }
        Ok(Some(url)) => {
            r.line(format!("history URL: found, host {}", url.host()));
            for k in ["lang", "game_biz", "region", "authkey_ver"] {
                if let Some(v) = url.param(k) {
                    r.line(format!("  {k}={v}"));
                }
            }
            r.line("  authkey: present (not printed)");
            Some(url)
        }
    }
}

fn report_gacha(
    r: &mut Report,
    games: &[Game],
    now: u64,
) -> Vec<(&'static GachaGame, Option<PathBuf>)> {
    r.section("Gacha");
    let home = dirs::home_dir();
    let mut out = Vec::new();
    for game in GAMES {
        r.line("");
        r.line(format!("-- {} ({}) --", game.name, game.key));
        let install = gacha_install(r, game, games, home.as_deref());
        if let Some(dir) = &install {
            gacha_url(r, game, dir, now);
        }
        out.push((game, install));
    }
    out
}

/// One real sync into `<exe dir>/respawn-probe-gacha`, then what ended up there.
fn gacha_sync(r: &mut Report, game: &GachaGame, install: Option<&Path>, now: u64) {
    r.section(&format!("Gacha sync: {}", game.key));
    let Some(install) = install else {
        r.line("no install folder: nothing to sync");
        return;
    };
    let mut quiet = Report::default();
    let Some(url) = gacha_url(&mut quiet, game, install, now) else {
        r.line("no history URL in the cache: open the history page in the game, then run again");
        return;
    };
    let dir = output_path(0).parent().map_or_else(
        || PathBuf::from("respawn-probe-gacha"),
        |p| p.join("respawn-probe-gacha"),
    );
    let store = GachaStore::new(&dir);
    r.line(format!("history is stored in {}", display(store.dir())));
    let http = UreqHttp::new();
    let report = gacha::sync_once(
        &http,
        &store,
        game,
        &url,
        Some(gacha::client::DEFAULT_LANG),
        &mut |code, page| {
            println!("  banner {code} page {page}");
            true
        },
    );
    r.line(format!("outcome: {:?}", report.outcome));
    r.line(format!("uid: {}", report.uid.as_deref().unwrap_or("-")));
    for b in &report.banners {
        r.line(format!(
            "  banner {}: {} new{}",
            b.code,
            b.added,
            b.error
                .as_ref()
                .map_or(String::new(), |e| format!(" (error: {e})"))
        ));
    }
    r.line(format!("new in total: {}", report.added));
    let Some(uid) = report.uid else {
        return;
    };
    let Some(archive) = store.load(game.key, &uid) else {
        return;
    };
    r.line(format!(
        "stored: {} pulls, timezone {}",
        archive.items.len(),
        archive.timezone
    ));
    for s in gacha::compute(game, &archive.items) {
        r.line(format!(
            "  {}: {} pulls, 5*={} 4*={} pity {}/{} avg {} 50-50 {}W/{}L/{}G",
            s.name_key,
            s.total,
            s.five,
            s.four,
            s.pity5,
            s.hard_pity_5,
            s.avg_pulls_5.map_or("-".into(), |a| format!("{a:.1}")),
            s.won,
            s.lost,
            s.guaranteed
        ));
    }
}

fn output_path(stamp: u64) -> PathBuf {
    let name = format!("respawn-probe-{stamp}.txt");
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.join(&name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

const HOYOLAB_COOKIE_ENV: &str = "RESPAWN_HOYOLAB_COOKIE";

/// What each HoYoLAB request variant answers, for every game. Reads the cookie from the
/// environment, sends nothing but GET requests (the check-in is only asked for its status) and
/// prints no cookie value, no nickname and only a masked game uid.
fn hoyolab_test(r: &mut Report, now: u64) {
    r.section("HoYoLAB test");
    let Ok(text) = std::env::var(HOYOLAB_COOKIE_ENV) else {
        r.line(format!(
            "set {HOYOLAB_COOKIE_ENV} to the cookie text to run this"
        ));
        return;
    };
    let cookie = match hoyolab::Cookie::parse(&text) {
        Ok(c) => c,
        Err(e) => {
            r.line(format!(
                "the cookie in {HOYOLAB_COOKIE_ENV} is unusable: {e}"
            ));
            return;
        }
    };
    r.line(format!("cookie keys: {}", cookie.keys().join(", ")));
    r.line(format!(
        "user id: {}",
        cookie.uid().map_or_else(|| "-".into(), hoyolab::mask)
    ));
    let http = hoyolab::UreqHoyo::new();
    let mut rng = gacha::client::SplitMix::from_time();
    for game in hoyolab::GAMES {
        r.line(format!("-- {} ({}) --", game.name, game.key));
        let mut role: Option<hoyolab::Role> = None;
        for variant in Variant::ALL {
            match hoyolab::fetch_roles_with(&http, game, variant, &cookie, now, &mut rng) {
                Ok(roles) => {
                    let shown: Vec<String> = roles
                        .iter()
                        .map(|x| {
                            format!(
                                "uid {} {} level {}",
                                hoyolab::mask(&x.uid),
                                x.region,
                                x.level
                            )
                        })
                        .collect();
                    r.line(format!(
                        "roles [{}]: ok, {} account(s) {}",
                        variant.name(),
                        roles.len(),
                        shown.join("; ")
                    ));
                    if role.is_none() {
                        role = roles.into_iter().next();
                    }
                }
                Err(e) => r.line(format!("roles [{}]: {e}", variant.name())),
            }
        }
        match &role {
            Some(role) => {
                for variant in Variant::ALL {
                    match hoyolab::fetch_note_with(&http, game, variant, role, &cookie, now, &mut rng) {
                        Ok(n) => r.line(format!(
                            "note [{}]: ok, stamina {}/{}, full in {} s, {} expedition(s), daily {:?}",
                            variant.name(),
                            n.stamina.0,
                            n.stamina.1,
                            n.full_at.map_or(0, |t| t.saturating_sub(now)),
                            n.expeditions.len(),
                            n.daily
                        )),
                        Err(e) => r.line(format!("note [{}]: {e}", variant.name())),
                    }
                }
            }
            None => r.line("no account found: notes skipped"),
        }
        match hoyolab::check_info(&http, game, &cookie) {
            Ok((signed, days)) => r.line(format!(
                "check-in status (nothing sent): signed today {signed}, {days} day(s) this month"
            )),
            Err(e) => r.line(format!("check-in status: {e}")),
        }
    }
}

fn saves_test(
    r: &mut Report,
    platform: &WinPlatform,
    games: &[Game],
    file: Option<&Path>,
    now: u64,
) {
    use respawn_core::mock::MockPlatform;
    use respawn_core::saves::manifest::{LibraryKey, MANIFEST_URL, filter_file};
    use respawn_core::saves::resolve::{patterns_for, scan};
    use respawn_core::saves::{ManifestHttp, SavesConfig, UreqManifestHttp};

    r.section("Save locations (Ludusavi manifest)");
    let mock_games;
    let games = if games.is_empty() {
        r.line("no games found here: using the mock library");
        mock_games = MockPlatform::new().games().to_vec();
        &mock_games[..]
    } else {
        games
    };
    let manifest = match file {
        Some(f) => f.to_path_buf(),
        None => {
            let dir = output_path(now).with_file_name("respawn-probe-saves");
            let _ = std::fs::create_dir_all(&dir);
            let dest = dir.join("manifest.yaml");
            let started = Instant::now();
            match UreqManifestHttp::new().download(
                MANIFEST_URL,
                None,
                &dest,
                &std::sync::atomic::AtomicBool::new(false),
            ) {
                Ok(_) => r.line(format!(
                    "downloaded {} in {:.1} s",
                    display(&dest),
                    started.elapsed().as_secs_f32()
                )),
                Err(e) => {
                    r.line(format!("download failed: {e}"));
                    return;
                }
            }
            dest
        }
    };
    let keys: Vec<LibraryKey> = games.iter().map(LibraryKey::of).collect();
    let started = Instant::now();
    let subset = match filter_file(&manifest, &keys) {
        Ok(s) => s,
        Err(e) => return r.line(format!("cannot read the manifest: {e}")),
    };
    r.line(format!(
        "{}: {} bytes, filtered for {} games in {:.2} s, {} entries kept",
        display(&manifest),
        std::fs::metadata(&manifest).map_or(0, |m| m.len()),
        games.len(),
        started.elapsed().as_secs_f32(),
        subset.entries.len()
    ));
    let mut env = platform.saves_env();
    env.steam_root = env.steam_root.or_else(locate::steam_root);
    let config = SavesConfig::default();
    for g in games.iter().take(GAMES_LISTED_PER_SOURCE * 3) {
        let entries = subset.entries_for(g);
        if entries.is_empty() {
            r.line(format!("{}: no entry in the manifest", g.title));
            continue;
        }
        let patterns = patterns_for(g, &entries, &config, &env);
        let sc = scan(&patterns, g.install_dir.as_deref());
        r.line(format!(
            "{}: {} path(s), {} file(s), {} KB{}",
            g.title,
            patterns.len(),
            sc.files.len(),
            sc.total_bytes / 1024,
            if sc.over_limit { " (TOO LARGE)" } else { "" }
        ));
        for p in patterns.iter().take(6) {
            r.line(format!("    {}", display(Path::new(p))));
        }
        for w in &sc.warnings {
            r.line(format!("    warning: {w}"));
        }
    }
}

#[derive(Default)]
struct Args {
    set_default: Option<String>,
    hdr: Option<(String, bool)>,
    power: Option<String>,
    gacha_sync: Option<String>,
    hoyolab_test: bool,
    /// `Some(None)`: download; `Some(Some(file))`: use the file.
    saves_test: Option<Option<PathBuf>>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = std::env::args().skip(1);
    let mut out = Args::default();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--set-default" => {
                out.set_default = Some(args.next().ok_or("--set-default needs a device id")?);
            }
            "--hdr" => {
                let id = args.next().ok_or("--hdr needs a display id and on|off")?;
                let on = match args.next().as_deref() {
                    Some("on") => true,
                    Some("off") => false,
                    _ => return Err("--hdr needs on or off after the display id".into()),
                };
                out.hdr = Some((id, on));
            }
            "--power" => {
                out.power = Some(args.next().ok_or("--power needs a plan GUID")?);
            }
            "--gacha-sync" => {
                let key = args.next().ok_or("--gacha-sync needs hk4e, hkrpg or nap")?;
                if gacha::game_by_key(&key).is_none() {
                    return Err(format!("unknown Gacha game {key}: use hk4e, hkrpg or nap"));
                }
                out.gacha_sync = Some(key);
            }
            "--hoyolab-test" => out.hoyolab_test = true,
            "--saves-test" => {
                // An optional file name follows.
                let file = args.next().map(PathBuf::from);
                out.saves_test = Some(file);
            }
            "-h" | "--help" => {
                println!(
                    "respawn-probe [--set-default <audio device id>] [--hdr <display id> on|off] [--power <plan guid>] [--gacha-sync hk4e|hkrpg|nap] [--hoyolab-test] [--saves-test [manifest.yaml]]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(out)
}

fn main() {
    respawn_win::attach_parent_console();
    respawn_win::set_dpi_awareness();
    let args = match parse_args() {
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
    report_ubisoft(&mut r);
    report_battlenet(&mut r);
    let mut audio = platform.audio();
    report_audio(&mut r, audio.as_mut());
    report_processes(&mut r, &platform, &games);
    let mut sys = platform.system();
    let state = sys.state().ok();
    report_power(&mut r, state.as_ref());
    report_displays(&mut r);
    report_windows(&mut r, state.as_ref());
    let gacha_found = report_gacha(&mut r, &games, stamp);
    if let Some(key) = &args.gacha_sync
        && let Some((game, install)) = gacha_found.iter().find(|(g, _)| g.key == key)
    {
        gacha_sync(&mut r, game, install.as_deref(), stamp);
    }
    if args.hoyolab_test {
        hoyolab_test(&mut r, stamp);
    }
    if let Some(file) = &args.saves_test {
        saves_test(&mut r, &platform, &games, file.as_deref(), stamp);
    }
    if let Some(id) = args.set_default {
        set_default_roundtrip(&mut r, audio.as_mut(), &id);
    }
    if let Some((id, on)) = args.hdr {
        hdr_roundtrip(&mut r, sys.as_mut(), &id, on);
    }
    if let Some(guid) = args.power {
        power_roundtrip(&mut r, sys.as_mut(), &guid);
    }

    let path = output_path(stamp);
    match std::fs::write(&path, &r.text) {
        Ok(()) => r.line(format!("\nReport saved to {}", display(&path))),
        Err(e) => r.line(format!("\nCannot write {}: {e}", display(&path))),
    }
}
