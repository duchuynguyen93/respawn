//! Game Mode model and the pure engine. The engine only computes [`SysAction`]s from a
//! [`SysState`]; a [`SystemBackend`] performs them (Windows) or pretends to ([`MockSystem`]).
//!
//! Safety rules shared with the service: the restore data is written to disk before the first
//! action is applied, apps are only ever asked to close (never killed), and a list of
//! protected processes can never be closed or throttled.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::model::GameMeta;
use crate::pathutil;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HdrChoice {
    #[default]
    Keep,
    On,
    Off,
}

/// `game-mode.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameModeConfig {
    /// Master switch for games left on `GameModeOverride::Default`.
    pub enabled: bool,
    /// Power scheme GUID; `None` keeps the current one.
    pub power_plan: Option<String>,
    pub hdr: HdrChoice,
    /// Display ids; empty means every display that supports HDR.
    pub hdr_displays: Vec<String>,
    /// Exe names, closed politely while playing.
    pub close_apps: Vec<String>,
    /// Open the closed apps again when Game Mode ends.
    pub reopen_closed: bool,
    /// Exe names that get lowered priority and EcoQoS while playing.
    pub throttle_apps: Vec<String>,
}

impl Default for GameModeConfig {
    fn default() -> Self {
        GameModeConfig {
            enabled: false,
            power_plan: None,
            hdr: HdrChoice::Keep,
            hdr_displays: Vec::new(),
            close_apps: Vec::new(),
            reopen_closed: true,
            throttle_apps: Vec::new(),
        }
    }
}

/// Per-game choice, stored in `GameMeta::game_mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameModeOverride {
    #[default]
    Default,
    On,
    Off,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PowerPlan {
    pub guid: String,
    pub name: String,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Display {
    pub id: String,
    pub name: String,
    pub hdr_supported: bool,
    pub hdr_on: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SysProc {
    pub pid: u32,
    pub exe: PathBuf,
    /// Lowercase file name, with extension.
    pub exe_name: String,
    /// Has a visible top-level window (what the user would call "an open app").
    pub has_window: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SysState {
    pub power_plans: Vec<PowerPlan>,
    pub displays: Vec<Display>,
    pub processes: Vec<SysProc>,
}

impl SysState {
    /// What the UI needs to let the user pick apps: only processes with a window, one per
    /// exe name.
    pub fn ui_view(&self) -> SysState {
        let mut seen = HashSet::new();
        SysState {
            power_plans: self.power_plans.clone(),
            displays: self.displays.clone(),
            processes: self
                .processes
                .iter()
                .filter(|p| p.has_window && seen.insert(p.exe_name.clone()))
                .cloned()
                .collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SysAction {
    SetPowerPlan(String),
    SetHdr {
        display_id: String,
        on: bool,
    },
    /// `WM_CLOSE` to the top-level windows of `pid`; never a kill.
    CloseApp {
        pid: u32,
    },
    /// on: below-normal priority + EcoQoS; off: normal priority, the system decides again.
    Throttle {
        pid: u32,
        on: bool,
    },
    /// Open an app that Game Mode closed.
    Launch {
        exe: PathBuf,
    },
}

#[derive(Debug, Error)]
pub enum SysError {
    #[error("{0}")]
    Failed(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
}

pub trait SystemBackend: Send {
    fn state(&mut self) -> Result<SysState, SysError>;
    fn apply(&mut self, action: &SysAction) -> Result<(), SysError>;
    /// Whether an app Game Mode closed can still be started again.
    fn exe_exists(&self, path: &Path) -> bool {
        path.is_file()
    }
}

/// The backend of platforms without Game Mode support: sees nothing, changes nothing.
pub struct NullSystem;

impl SystemBackend for NullSystem {
    fn state(&mut self) -> Result<SysState, SysError> {
        Ok(SysState::default())
    }
    fn apply(&mut self, _action: &SysAction) -> Result<(), SysError> {
        Ok(())
    }
}

/// Written to `game-mode-restore.json` before the first change, so a crash cannot leave the
/// machine in Game Mode for good.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameModeRestore {
    /// Scheme that was active before.
    pub power_plan: Option<String>,
    /// (display id, HDR state before).
    pub hdr: Vec<(String, bool)>,
    /// Exes that were closed, without duplicates.
    pub closed: Vec<PathBuf>,
    pub throttled: Vec<u32>,
}

impl GameModeRestore {
    pub fn is_empty(&self) -> bool {
        self.power_plan.is_none()
            && self.hdr.is_empty()
            && self.closed.is_empty()
            && self.throttled.is_empty()
    }
}

/// Processes that must never be touched besides the fixed list: the running game itself.
#[derive(Clone, Debug, Default)]
pub struct Protect {
    /// Exe file names of running games.
    pub exe_names: Vec<String>,
    /// Install folders of running games; everything running below them is protected.
    pub dirs: Vec<PathBuf>,
}

impl Protect {
    fn covers(&self, p: &SysProc) -> bool {
        let name = norm_exe(&p.exe_name);
        if self.exe_names.iter().any(|n| norm_exe(n) == name) {
            return true;
        }
        let comps = pathutil::path_components(&p.exe);
        self.dirs
            .iter()
            .any(|d| pathutil::is_within(&comps, &pathutil::path_components(d)))
    }
}

/// Lowercase, trimmed, without a trailing `.exe`.
pub fn norm_exe(name: &str) -> String {
    let n = name.trim().to_lowercase();
    n.strip_suffix(".exe").map(str::to_string).unwrap_or(n)
}

/// Why an exe may never be closed or throttled (shown by the UI), `None` when it may.
/// Accepts the name with or without `.exe`, any case.
pub fn blocked_reason(exe_name: &str) -> Option<&'static str> {
    const SYSTEM: &[&str] = &[
        "system",
        "smss",
        "csrss",
        "wininit",
        "winlogon",
        "services",
        "lsass",
        "svchost",
        "dwm",
        "explorer",
        "sihost",
        "ctfmon",
        "fontdrvhost",
        "audiodg",
    ];
    const LAUNCHERS: &[&str] = &[
        "steam",
        "steamwebhelper",
        "epicgameslauncher",
        "galaxyclient",
        "galaxyclienthelper",
        "upc",
        "uplaywebcore",
        "battle.net",
        "agent",
    ];
    const ANTI_CHEAT: &[&str] = &[
        "easyanticheat",
        "easyanticheat_eos",
        "beservice",
        "vgc",
        "vgtray",
        "faceit",
        "faceitservice",
    ];
    const GPU: &[&str] = &["nvcontainer", "nvidia app", "radeonsoftware"];
    let n = norm_exe(exe_name);
    let n = n.as_str();
    if SYSTEM.contains(&n) {
        Some("Windows system process")
    } else if n == "respawn" {
        Some("Respawn itself")
    } else if LAUNCHERS.contains(&n) {
        Some("Game launcher")
    } else if ANTI_CHEAT.contains(&n) {
        Some("Anti-cheat service")
    } else if GPU.contains(&n) {
        Some("Graphics driver software")
    } else {
        None
    }
}

fn is_blocked(p: &SysProc, protect: &Protect) -> bool {
    blocked_reason(&p.exe_name).is_some() || protect.covers(p)
}

fn listed(list: &[String], exe_name: &str) -> bool {
    let n = norm_exe(exe_name);
    list.iter().any(|x| norm_exe(x) == n)
}

fn same_guid(a: &str, b: &str) -> bool {
    a.trim_matches(['{', '}'])
        .eq_ignore_ascii_case(b.trim_matches(['{', '}']))
}

/// Does this game ask for Game Mode?
pub fn game_mode_wanted(cfg: &GameModeConfig, meta: &GameMeta) -> bool {
    match meta.game_mode {
        GameModeOverride::On => true,
        GameModeOverride::Off => false,
        GameModeOverride::Default => cfg.enabled,
    }
}

/// Actions that put back what `restore` recorded, only where the state still differs.
/// Never launches anything.
fn undo(restore: &GameModeRestore, state: &SysState) -> Vec<SysAction> {
    let mut actions = Vec::new();
    if let Some(prev) = restore.power_plan.as_deref()
        && let Some(target) = state.power_plans.iter().find(|p| same_guid(&p.guid, prev))
        && !target.active
    {
        actions.push(SysAction::SetPowerPlan(target.guid.clone()));
    }
    for (id, was_on) in &restore.hdr {
        if let Some(d) = state.displays.iter().find(|d| &d.id == id)
            && d.hdr_supported
            && d.hdr_on != *was_on
        {
            actions.push(SysAction::SetHdr {
                display_id: id.clone(),
                on: *was_on,
            });
        }
    }
    for pid in &restore.throttled {
        if state.processes.iter().any(|p| p.pid == *pid) {
            actions.push(SysAction::Throttle {
                pid: *pid,
                on: false,
            });
        }
    }
    actions
}

/// After a crash: put things back, but do not start apps out of the blue.
pub fn recover(restore: &GameModeRestore, state: &SysState) -> Vec<SysAction> {
    undo(restore, state)
}

#[derive(Debug, Default)]
pub struct GameModeEngine {
    active: bool,
    restore: GameModeRestore,
}

impl GameModeEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// What `exit` would undo; the service persists it before applying actions.
    pub fn restore(&self) -> &GameModeRestore {
        &self.restore
    }

    /// Starts Game Mode. Records only what is about to change.
    pub fn enter(
        &mut self,
        cfg: &GameModeConfig,
        state: &SysState,
        protect: &Protect,
    ) -> Vec<SysAction> {
        if self.active {
            return Vec::new();
        }
        self.active = true;
        self.restore = GameModeRestore::default();
        let mut actions = Vec::new();

        if let Some(want) = cfg.power_plan.as_deref()
            && let Some(target) = state.power_plans.iter().find(|p| same_guid(&p.guid, want))
            && let Some(current) = state.power_plans.iter().find(|p| p.active)
            && !target.active
        {
            self.restore.power_plan = Some(current.guid.clone());
            actions.push(SysAction::SetPowerPlan(target.guid.clone()));
        }

        let hdr_want = match cfg.hdr {
            HdrChoice::Keep => None,
            HdrChoice::On => Some(true),
            HdrChoice::Off => Some(false),
        };
        if let Some(on) = hdr_want {
            for d in &state.displays {
                let chosen = cfg.hdr_displays.is_empty() || cfg.hdr_displays.contains(&d.id);
                if d.hdr_supported && chosen && d.hdr_on != on {
                    self.restore.hdr.push((d.id.clone(), d.hdr_on));
                    actions.push(SysAction::SetHdr {
                        display_id: d.id.clone(),
                        on,
                    });
                }
            }
        }

        let mut closed_pids = HashSet::new();
        for p in &state.processes {
            if !p.has_window || is_blocked(p, protect) || !listed(&cfg.close_apps, &p.exe_name) {
                continue;
            }
            actions.push(SysAction::CloseApp { pid: p.pid });
            closed_pids.insert(p.pid);
            if cfg.reopen_closed && !self.restore.closed.contains(&p.exe) {
                self.restore.closed.push(p.exe.clone());
            }
        }

        for p in &state.processes {
            if closed_pids.contains(&p.pid)
                || is_blocked(p, protect)
                || !listed(&cfg.throttle_apps, &p.exe_name)
            {
                continue;
            }
            self.restore.throttled.push(p.pid);
            actions.push(SysAction::Throttle {
                pid: p.pid,
                on: true,
            });
        }
        actions
    }

    /// Every poll while active: throttle processes that appeared since (browsers spawn them
    /// all the time). Never closes anything, so an app the user opens while playing stays.
    pub fn reconcile(
        &mut self,
        cfg: &GameModeConfig,
        state: &SysState,
        protect: &Protect,
    ) -> Vec<SysAction> {
        if !self.active {
            return Vec::new();
        }
        // Forget dead pids: a reused pid must not be touched on exit.
        self.restore
            .throttled
            .retain(|pid| state.processes.iter().any(|p| p.pid == *pid));
        let mut actions = Vec::new();
        for p in &state.processes {
            if self.restore.throttled.contains(&p.pid)
                || is_blocked(p, protect)
                || !listed(&cfg.throttle_apps, &p.exe_name)
            {
                continue;
            }
            self.restore.throttled.push(p.pid);
            actions.push(SysAction::Throttle {
                pid: p.pid,
                on: true,
            });
        }
        actions
    }

    /// Ends Game Mode. Apps that were closed are launched again when they are not running
    /// and `exists` says the file is still there.
    pub fn exit(&mut self, state: &SysState, exists: &dyn Fn(&Path) -> bool) -> Vec<SysAction> {
        if !self.active {
            return Vec::new();
        }
        self.active = false;
        let restore = std::mem::take(&mut self.restore);
        let mut actions = undo(&restore, state);
        for exe in &restore.closed {
            let comps = pathutil::path_components(exe);
            let running = state
                .processes
                .iter()
                .any(|p| pathutil::path_components(&p.exe) == comps);
            if !running && exists(exe) {
                actions.push(SysAction::Launch { exe: exe.clone() });
            }
        }
        actions
    }

    /// Leaves Game Mode because the app itself is quitting: restore, but launch nothing.
    pub fn shutdown(&mut self, state: &SysState) -> Vec<SysAction> {
        if !self.active {
            return Vec::new();
        }
        self.active = false;
        let restore = std::mem::take(&mut self.restore);
        recover(&restore, state)
    }
}

// ---------------------------------------------------------------------------------------
// Mock backend

struct MockInner {
    state: SysState,
    next_pid: u32,
    throttled: Vec<u32>,
    missing: Vec<PathBuf>,
    log: Vec<SysAction>,
}

/// In-memory backend; clones share one state, like [`crate::mock::MockAudio`].
#[derive(Clone)]
pub struct MockSystem {
    inner: Arc<Mutex<MockInner>>,
}

impl Default for MockSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl MockSystem {
    /// 3 power plans (Balanced active), 2 displays, 5 apps with windows.
    pub fn new() -> Self {
        let plan = |guid: &str, name: &str, active| PowerPlan {
            guid: guid.into(),
            name: name.into(),
            active,
        };
        let proc = |pid, exe: &str| SysProc {
            pid,
            exe: PathBuf::from(exe),
            exe_name: pathutil::components(exe).pop().unwrap_or_default(),
            has_window: true,
        };
        Self::with_state(SysState {
            power_plans: vec![
                plan("381b4222-f694-41f0-9685-ff5bb260df2e", "Balanced", true),
                plan(
                    "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c",
                    "High performance",
                    false,
                ),
                plan("a1841308-3541-4fab-bc81-f71556f20b4a", "Power saver", false),
            ],
            displays: vec![
                Display {
                    id: "mock:asus".into(),
                    name: "ASUS VG27AQ".into(),
                    hdr_supported: true,
                    hdr_on: false,
                },
                Display {
                    id: "mock:hongxia".into(),
                    name: "Hongxia 480Hz".into(),
                    hdr_supported: false,
                    hdr_on: false,
                },
            ],
            processes: vec![
                proc(
                    5001,
                    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                ),
                proc(5002, r"C:\Users\me\AppData\Local\Discord\app\discord.exe"),
                proc(5003, r"C:\Users\me\AppData\Roaming\Spotify\spotify.exe"),
                proc(5004, r"C:\Program Files\obs-studio\bin\64bit\obs64.exe"),
                proc(5005, r"C:\Program Files\Microsoft OneDrive\onedrive.exe"),
            ],
        })
    }

    pub fn with_state(state: SysState) -> Self {
        let next_pid = state.processes.iter().map(|p| p.pid).max().unwrap_or(5000) + 1;
        MockSystem {
            inner: Arc::new(Mutex::new(MockInner {
                state,
                next_pid,
                throttled: Vec::new(),
                missing: Vec::new(),
                log: Vec::new(),
            })),
        }
    }

    pub fn snapshot(&self) -> SysState {
        self.inner.lock().unwrap().state.clone()
    }

    /// Pids currently throttled.
    pub fn throttled(&self) -> Vec<u32> {
        self.inner.lock().unwrap().throttled.clone()
    }

    /// Every action applied successfully, in order.
    pub fn actions(&self) -> Vec<SysAction> {
        self.inner.lock().unwrap().log.clone()
    }

    /// Starts a fake process; returns its pid.
    pub fn add_process(&self, exe: impl Into<PathBuf>, has_window: bool) -> u32 {
        let exe = exe.into();
        let mut g = self.inner.lock().unwrap();
        let pid = g.next_pid;
        g.next_pid += 1;
        g.state.processes.push(SysProc {
            pid,
            exe_name: pathutil::file_name_lower(&exe),
            exe,
            has_window,
        });
        pid
    }

    /// Makes `exe_exists` answer false for this path (a deleted app).
    pub fn mark_missing(&self, exe: impl Into<PathBuf>) {
        self.inner.lock().unwrap().missing.push(exe.into());
    }
}

impl SystemBackend for MockSystem {
    fn state(&mut self) -> Result<SysState, SysError> {
        Ok(self.snapshot())
    }

    fn apply(&mut self, action: &SysAction) -> Result<(), SysError> {
        let mut g = self.inner.lock().unwrap();
        match action {
            SysAction::SetPowerPlan(guid) => {
                if !g.state.power_plans.iter().any(|p| same_guid(&p.guid, guid)) {
                    return Err(SysError::Failed(format!("no power plan {guid}")));
                }
                for p in &mut g.state.power_plans {
                    p.active = same_guid(&p.guid, guid);
                }
            }
            SysAction::SetHdr { display_id, on } => {
                let Some(d) = g.state.displays.iter_mut().find(|d| &d.id == display_id) else {
                    return Err(SysError::Failed(format!("no display {display_id}")));
                };
                if !d.hdr_supported {
                    return Err(SysError::Unsupported(format!("{} has no HDR", d.name)));
                }
                d.hdr_on = *on;
            }
            SysAction::CloseApp { pid } => {
                if !g.state.processes.iter().any(|p| p.pid == *pid) {
                    return Err(SysError::Failed(format!("no process {pid}")));
                }
                g.state.processes.retain(|p| p.pid != *pid);
                g.throttled.retain(|t| t != pid);
            }
            SysAction::Throttle { pid, on } => {
                if !g.state.processes.iter().any(|p| p.pid == *pid) {
                    return Err(SysError::Failed(format!("no process {pid}")));
                }
                g.throttled.retain(|t| t != pid);
                if *on {
                    g.throttled.push(*pid);
                }
            }
            SysAction::Launch { exe } => {
                let pid = g.next_pid;
                g.next_pid += 1;
                g.state.processes.push(SysProc {
                    pid,
                    exe_name: pathutil::file_name_lower(exe),
                    exe: exe.clone(),
                    has_window: true,
                });
            }
        }
        g.log.push(action.clone());
        Ok(())
    }

    fn exe_exists(&self, path: &Path) -> bool {
        !self.inner.lock().unwrap().missing.iter().any(|m| m == path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> GameModeConfig {
        GameModeConfig {
            enabled: true,
            power_plan: Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".into()),
            hdr: HdrChoice::On,
            hdr_displays: Vec::new(),
            close_apps: vec!["chrome.exe".into(), "OBS64".into()],
            reopen_closed: true,
            throttle_apps: vec!["discord.exe".into()],
        }
    }

    fn state() -> SysState {
        MockSystem::new().snapshot()
    }

    fn engine_enter(cfg: &GameModeConfig, st: &SysState) -> (GameModeEngine, Vec<SysAction>) {
        let mut e = GameModeEngine::new();
        let a = e.enter(cfg, st, &Protect::default());
        (e, a)
    }

    #[test]
    fn enter_changes_only_what_differs_and_records_it() {
        let (e, actions) = engine_enter(&cfg(), &state());
        assert_eq!(
            actions,
            [
                SysAction::SetPowerPlan("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".into()),
                SysAction::SetHdr {
                    display_id: "mock:asus".into(),
                    on: true
                },
                SysAction::CloseApp { pid: 5001 },
                SysAction::CloseApp { pid: 5004 },
                SysAction::Throttle {
                    pid: 5002,
                    on: true
                },
            ]
        );
        let r = e.restore();
        assert_eq!(
            r.power_plan.as_deref(),
            Some("381b4222-f694-41f0-9685-ff5bb260df2e")
        );
        assert_eq!(r.hdr, [("mock:asus".to_string(), false)]);
        assert_eq!(r.closed.len(), 2);
        assert_eq!(r.throttled, [5002]);

        // Already on the plan, HDR already on: nothing to change, nothing to record.
        let mut st = state();
        st.power_plans[0].active = false;
        st.power_plans[1].active = true;
        st.displays[0].hdr_on = true;
        let (e, actions) = engine_enter(&cfg(), &st);
        assert!(
            actions
                .iter()
                .all(|a| !matches!(a, SysAction::SetPowerPlan(_) | SysAction::SetHdr { .. }))
        );
        assert!(e.restore().power_plan.is_none() && e.restore().hdr.is_empty());
    }

    #[test]
    fn keep_choices_and_unsupported_displays_are_left_alone() {
        let c = GameModeConfig {
            enabled: true,
            ..Default::default()
        };
        let (e, actions) = engine_enter(&c, &state());
        assert!(actions.is_empty());
        assert!(e.is_active() && e.restore().is_empty());
        // HDR on for all: the display without support is skipped; a chosen list narrows it.
        let mut c = cfg();
        c.hdr_displays = vec!["mock:hongxia".into()];
        let (_, actions) = engine_enter(&c, &state());
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, SysAction::SetHdr { .. }))
        );
    }

    #[test]
    fn windowless_apps_are_not_closed_but_can_be_throttled() {
        let mut st = state();
        st.processes[0].has_window = false; // chrome without a window
        let mut c = cfg();
        c.throttle_apps.push("chrome.exe".into());
        let (e, actions) = engine_enter(&c, &st);
        assert!(!actions.contains(&SysAction::CloseApp { pid: 5001 }));
        assert!(actions.contains(&SysAction::Throttle {
            pid: 5001,
            on: true
        }));
        assert_eq!(e.restore().closed.len(), 1); // only obs64
    }

    #[test]
    fn reopen_off_records_nothing_to_launch() {
        let mut c = cfg();
        c.reopen_closed = false;
        let (mut e, actions) = engine_enter(&c, &state());
        assert!(actions.contains(&SysAction::CloseApp { pid: 5001 }));
        assert!(e.restore().closed.is_empty());
        let mut sys = MockSystem::new();
        for a in &actions {
            sys.apply(a).unwrap();
        }
        let out = e.exit(&sys.snapshot(), &|_| true);
        assert!(!out.iter().any(|a| matches!(a, SysAction::Launch { .. })));
    }

    #[test]
    fn exit_puts_everything_back_and_relaunches_closed_apps() {
        let mut sys = MockSystem::new();
        let before = sys.snapshot();
        let (mut e, actions) = engine_enter(&cfg(), &sys.snapshot());
        for a in &actions {
            sys.apply(a).unwrap();
        }
        assert_eq!(sys.throttled(), [5002]);
        assert!(sys.snapshot().displays[0].hdr_on);
        let out = e.exit(&sys.snapshot(), &|_| true);
        assert_eq!(
            out,
            [
                SysAction::SetPowerPlan("381b4222-f694-41f0-9685-ff5bb260df2e".into()),
                SysAction::SetHdr {
                    display_id: "mock:asus".into(),
                    on: false
                },
                SysAction::Throttle {
                    pid: 5002,
                    on: false
                },
                SysAction::Launch {
                    exe: before.processes[0].exe.clone()
                },
                SysAction::Launch {
                    exe: before.processes[3].exe.clone()
                },
            ]
        );
        assert!(!e.is_active() && e.restore().is_empty());
        for a in &out {
            sys.apply(a).unwrap();
        }
        let after = sys.snapshot();
        assert_eq!(after.power_plans, before.power_plans);
        assert_eq!(after.displays, before.displays);
        assert!(sys.throttled().is_empty());
        let names: Vec<_> = after
            .processes
            .iter()
            .map(|p| p.exe_name.as_str())
            .collect();
        assert!(names.contains(&"chrome.exe") && names.contains(&"obs64.exe"));
        // A second exit does nothing.
        assert!(e.exit(&after, &|_| true).is_empty());
    }

    #[test]
    fn exit_skips_apps_that_run_again_or_vanished() {
        let mut sys = MockSystem::new();
        let chrome = sys.snapshot().processes[0].exe.clone();
        let obs = sys.snapshot().processes[3].exe.clone();
        let (mut e, actions) = engine_enter(&cfg(), &sys.snapshot());
        for a in &actions {
            sys.apply(a).unwrap();
        }
        sys.add_process(chrome.clone(), true); // the user reopened chrome meanwhile
        sys.mark_missing(obs.clone()); // obs was uninstalled
        let missing = |p: &Path| sys.exe_exists(p);
        let out = e.exit(&sys.snapshot(), &missing);
        assert!(!out.iter().any(|a| matches!(a, SysAction::Launch { .. })));
    }

    #[test]
    fn reconcile_throttles_new_pids_and_never_recloses() {
        let mut c = cfg();
        c.throttle_apps = vec!["chrome.exe".into(), "discord.exe".into()];
        c.close_apps = vec!["obs64.exe".into()];
        let mut sys = MockSystem::new();
        let (mut e, actions) = engine_enter(&c, &sys.snapshot());
        for a in &actions {
            sys.apply(a).unwrap();
        }
        let p = Protect::default();
        assert!(e.reconcile(&c, &sys.snapshot(), &p).is_empty());
        // Chrome spawns a helper, and the user reopens obs while playing.
        let helper = sys.add_process(r"C:\chrome\chrome.exe", false);
        sys.add_process(r"C:\obs\obs64.exe", true);
        let out = e.reconcile(&c, &sys.snapshot(), &p);
        assert_eq!(
            out,
            [SysAction::Throttle {
                pid: helper,
                on: true
            }]
        );
        assert!(e.restore().throttled.contains(&helper));
        // Same state again: nothing new.
        assert!(e.reconcile(&c, &sys.snapshot(), &p).is_empty());
    }

    #[test]
    fn reconcile_forgets_dead_pids() {
        let mut c = cfg();
        c.close_apps.clear();
        let mut sys = MockSystem::new();
        let (mut e, actions) = engine_enter(&c, &sys.snapshot());
        for a in &actions {
            sys.apply(a).unwrap();
        }
        assert_eq!(e.restore().throttled, [5002]);
        sys.apply(&SysAction::CloseApp { pid: 5002 }).unwrap();
        e.reconcile(&c, &sys.snapshot(), &Protect::default());
        assert!(e.restore().throttled.is_empty());
    }

    #[test]
    fn blocklist_and_running_game_are_never_touched() {
        let mut st = state();
        let mk = |pid, exe: &str| SysProc {
            pid,
            exe: PathBuf::from(exe),
            exe_name: pathutil::file_name_lower(Path::new(exe)),
            has_window: true,
        };
        st.processes.push(mk(10, r"C:\Windows\explorer.exe"));
        st.processes.push(mk(11, r"C:\Games\Foo\foo.exe"));
        st.processes.push(mk(12, r"C:\Games\Foo\Tools\overlay.exe"));
        st.processes.push(mk(13, r"C:\Games\FooBar\other.exe"));
        let mut c = cfg();
        c.close_apps = vec![
            "explorer.exe".into(),
            "foo.exe".into(),
            "overlay.exe".into(),
            "other.exe".into(),
        ];
        c.throttle_apps = vec!["EasyAntiCheat".into(), "steam.exe".into()];
        st.processes.push(mk(14, r"C:\Games\Foo\EasyAntiCheat.exe"));
        st.processes.push(mk(15, r"C:\Steam\steam.exe"));
        let protect = Protect {
            exe_names: vec!["foo.exe".into()],
            dirs: vec![PathBuf::from(r"c:\games\foo")],
        };
        let mut e = GameModeEngine::new();
        let actions = e.enter(&c, &st, &protect);
        let closed: Vec<u32> = actions
            .iter()
            .filter_map(|a| match a {
                SysAction::CloseApp { pid } => Some(*pid),
                _ => None,
            })
            .collect();
        // Only the sibling folder with a similar name is fair game.
        assert_eq!(closed, [13]);
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, SysAction::Throttle { .. }))
        );
    }

    #[test]
    fn blocked_reason_covers_the_fixed_list() {
        assert!(blocked_reason("Explorer.EXE").is_some());
        assert!(blocked_reason("steamwebhelper").is_some());
        assert!(blocked_reason("battle.net.exe").is_some());
        assert!(blocked_reason("NVIDIA App.exe").is_some());
        assert!(blocked_reason("respawn.exe").is_some());
        assert!(blocked_reason("vgc.exe").is_some());
        assert!(blocked_reason("chrome.exe").is_none());
        assert!(blocked_reason("steamer.exe").is_none());
    }

    #[test]
    fn recover_restores_but_never_launches() {
        let mut sys = MockSystem::new();
        let (e, actions) = engine_enter(&cfg(), &sys.snapshot());
        for a in &actions {
            sys.apply(a).unwrap();
        }
        let saved = e.restore().clone();
        let out = recover(&saved, &sys.snapshot());
        assert!(out.iter().any(|a| matches!(a, SysAction::SetPowerPlan(_))));
        assert!(!out.iter().any(|a| matches!(a, SysAction::Launch { .. })));
        // A restore that survives a restart where the state is already back: no actions.
        let mut fresh = MockSystem::new().snapshot();
        fresh.processes.retain(|p| p.pid != 5002);
        assert!(recover(&saved, &fresh).is_empty());
    }

    #[test]
    fn shutdown_does_not_launch() {
        let mut sys = MockSystem::new();
        let (mut e, actions) = engine_enter(&cfg(), &sys.snapshot());
        for a in &actions {
            sys.apply(a).unwrap();
        }
        let out = e.shutdown(&sys.snapshot());
        assert!(!out.is_empty());
        assert!(!out.iter().any(|a| matches!(a, SysAction::Launch { .. })));
        assert!(!e.is_active());
    }

    #[test]
    fn override_decides_per_game() {
        let mut c = GameModeConfig::default();
        let meta = |o| GameMeta {
            game_mode: o,
            ..Default::default()
        };
        assert!(!game_mode_wanted(&c, &meta(GameModeOverride::Default)));
        assert!(game_mode_wanted(&c, &meta(GameModeOverride::On)));
        c.enabled = true;
        assert!(game_mode_wanted(&c, &meta(GameModeOverride::Default)));
        assert!(!game_mode_wanted(&c, &meta(GameModeOverride::Off)));
    }

    #[test]
    fn config_and_override_serde_defaults() {
        let c: GameModeConfig = serde_json::from_str(r#"{"enabled": true}"#).unwrap();
        assert!(c.enabled && c.reopen_closed && c.hdr == HdrChoice::Keep);
        assert_eq!(serde_json::to_string(&HdrChoice::Off).unwrap(), "\"off\"");
        let m: GameMeta = serde_json::from_str(r#"{"favorite": true}"#).unwrap();
        assert_eq!(m.game_mode, GameModeOverride::Default);
    }

    #[test]
    fn ui_view_keeps_windowed_apps_once() {
        let mut sys = MockSystem::new();
        sys.add_process(r"C:\x\chrome.exe", true);
        sys.add_process(r"C:\x\svc.exe", false);
        let v = sys.state().unwrap().ui_view();
        let names: Vec<_> = v.processes.iter().map(|p| p.exe_name.as_str()).collect();
        assert_eq!(
            names,
            [
                "chrome.exe",
                "discord.exe",
                "spotify.exe",
                "obs64.exe",
                "onedrive.exe"
            ]
        );
    }

    #[test]
    fn mock_rejects_bad_actions() {
        let mut sys = MockSystem::new();
        assert!(sys.apply(&SysAction::SetPowerPlan("nope".into())).is_err());
        assert!(
            sys.apply(&SysAction::SetHdr {
                display_id: "mock:hongxia".into(),
                on: true
            })
            .is_err()
        );
        assert!(sys.apply(&SysAction::CloseApp { pid: 1 }).is_err());
        assert!(sys.actions().is_empty());
    }
}
