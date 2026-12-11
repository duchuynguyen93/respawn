//! Audio model and the pure profile engine. The engine only computes actions; an
//! [`AudioBackend`] performs them.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::model::GameId;

const VOLUME_EPSILON: f32 = 0.001;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Flow {
    Render,
    Capture,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub flow: Flow,
    pub is_default: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioSession {
    pub pid: u32,
    /// Lowercase file name.
    pub exe_name: String,
    pub display_name: String,
    pub device_id: String,
    pub volume: f32,
    pub muted: bool,
}

/// The three Windows default-device roles. Respawn sets all three when a profile switches a
/// device, but the user may have given each a different device, so each is read and put back
/// on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Role {
    Console,
    Multimedia,
    Communications,
}

pub const ROLES: [Role; 3] = [Role::Console, Role::Multimedia, Role::Communications];

/// The default device of each role for one flow. `None`: no default, or not recorded.
///
/// Old files (`restore-point.json` from before the roles were split) hold one device id, or
/// null, per flow: that id is read as the device of all three roles, which is what the old
/// restore did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RoleDefaultsRepr")]
pub struct RoleDefaults {
    pub console: Option<String>,
    pub multimedia: Option<String>,
    pub communications: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RoleDefaultsRepr {
    Legacy(Option<String>),
    Roles {
        #[serde(default)]
        console: Option<String>,
        #[serde(default)]
        multimedia: Option<String>,
        #[serde(default)]
        communications: Option<String>,
    },
}

impl From<RoleDefaultsRepr> for RoleDefaults {
    fn from(r: RoleDefaultsRepr) -> Self {
        match r {
            RoleDefaultsRepr::Legacy(id) => RoleDefaults {
                console: id.clone(),
                multimedia: id.clone(),
                communications: id,
            },
            RoleDefaultsRepr::Roles {
                console,
                multimedia,
                communications,
            } => RoleDefaults {
                console,
                multimedia,
                communications,
            },
        }
    }
}

impl RoleDefaults {
    /// The same device for every role.
    pub fn all(id: impl Into<String>) -> Self {
        let id = id.into();
        RoleDefaults {
            console: Some(id.clone()),
            multimedia: Some(id.clone()),
            communications: Some(id),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.console.is_none() && self.multimedia.is_none() && self.communications.is_none()
    }

    pub fn get(&self, role: Role) -> Option<&str> {
        match role {
            Role::Console => self.console.as_deref(),
            Role::Multimedia => self.multimedia.as_deref(),
            Role::Communications => self.communications.as_deref(),
        }
    }

    pub fn set(&mut self, role: Role, id: Option<String>) {
        match role {
            Role::Console => self.console = id,
            Role::Multimedia => self.multimedia = id,
            Role::Communications => self.communications = id,
        }
    }
}

/// What to do so that `current` becomes `target` for one flow: only roles that have a target
/// and differ are touched. All three roles moving to one device is a single `SetDefault`;
/// otherwise each role is set on its own, so a role the user kept apart (headset for calls)
/// is never overwritten with another role's device.
pub fn plan_role_restore(
    flow: Flow,
    target: &RoleDefaults,
    current: &RoleDefaults,
) -> Vec<AudioAction> {
    let todo: Vec<(Role, &str)> = ROLES
        .into_iter()
        .filter_map(|r| {
            let id = target.get(r)?;
            (current.get(r) != Some(id)).then_some((r, id))
        })
        .collect();
    if todo.len() == ROLES.len() && todo.iter().all(|(_, id)| *id == todo[0].1) {
        return vec![AudioAction::SetDefault {
            device_id: todo[0].1.to_string(),
            flow,
        }];
    }
    todo.into_iter()
        .map(|(role, id)| AudioAction::SetDefaultRole {
            device_id: id.to_string(),
            flow,
            role,
        })
        .collect()
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioState {
    pub devices: Vec<AudioDevice>,
    pub sessions: Vec<AudioSession>,
    /// Default device per role and flow. A flow that is missing here has the same device
    /// (`AudioDevice::is_default`) for all roles.
    #[serde(default)]
    pub roles: HashMap<Flow, RoleDefaults>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Trigger {
    Game(GameId),
    /// Lowercase exe file name.
    Exe(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppVolume {
    pub exe_name: String,
    /// 0..=1
    pub volume: f32,
    pub muted: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioProfile {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub trigger: Trigger,
    /// Device ids; `None` keeps the current one.
    pub output: Option<String>,
    pub input: Option<String>,
    pub volumes: Vec<AppVolume>,
    pub restore_on_exit: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AudioAction {
    /// Sets all three roles.
    SetDefault {
        device_id: String,
        flow: Flow,
    },
    /// Sets one role only.
    SetDefaultRole {
        device_id: String,
        flow: Flow,
        role: Role,
    },
    SetAppVolume {
        exe_name: String,
        volume: f32,
    },
    SetAppMute {
        exe_name: String,
        muted: bool,
    },
}

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("audio backend: {0}")]
    Backend(String),
}

pub trait AudioBackend: Send {
    fn state(&mut self) -> Result<AudioState, AudioError>;
    /// A device or session that no longer exists gives `Err(NotFound)`; callers log and skip.
    fn apply(&mut self, action: &AudioAction) -> Result<(), AudioError>;
}

impl AudioState {
    pub fn default_device(&self, flow: Flow) -> Option<&AudioDevice> {
        self.devices.iter().find(|d| d.flow == flow && d.is_default)
    }

    fn default_id(&self, flow: Flow) -> Option<&str> {
        self.default_device(flow).map(|d| d.id.as_str())
    }

    /// The default device of each role (the console one for all, when roles are not reported).
    pub fn role_defaults(&self, flow: Flow) -> RoleDefaults {
        self.roles.get(&flow).cloned().unwrap_or_else(|| {
            self.default_id(flow)
                .map(RoleDefaults::all)
                .unwrap_or_default()
        })
    }

    /// Applies an action to this in-memory state (used by the mock backend and tests).
    pub fn apply_action(&mut self, action: &AudioAction) -> Result<(), AudioError> {
        match action {
            AudioAction::SetDefault { device_id, flow } => {
                if !self
                    .devices
                    .iter()
                    .any(|d| &d.id == device_id && d.flow == *flow)
                {
                    return Err(AudioError::NotFound(device_id.clone()));
                }
                for d in self.devices.iter_mut().filter(|d| d.flow == *flow) {
                    d.is_default = &d.id == device_id;
                }
                // All roles now have this device, which is what a missing entry means.
                self.roles.remove(flow);
            }
            AudioAction::SetDefaultRole {
                device_id,
                flow,
                role,
            } => {
                if !self
                    .devices
                    .iter()
                    .any(|d| &d.id == device_id && d.flow == *flow)
                {
                    return Err(AudioError::NotFound(device_id.clone()));
                }
                let mut roles = self.role_defaults(*flow);
                roles.set(*role, Some(device_id.clone()));
                if *role == Role::Console {
                    for d in self.devices.iter_mut().filter(|d| d.flow == *flow) {
                        d.is_default = &d.id == device_id;
                    }
                }
                self.roles.insert(*flow, roles);
            }
            AudioAction::SetAppVolume { exe_name, volume } => {
                let mut hit = false;
                for s in self
                    .sessions
                    .iter_mut()
                    .filter(|s| s.exe_name.eq_ignore_ascii_case(exe_name))
                {
                    s.volume = volume.clamp(0.0, 1.0);
                    hit = true;
                }
                if !hit {
                    return Err(AudioError::NotFound(exe_name.clone()));
                }
            }
            AudioAction::SetAppMute { exe_name, muted } => {
                let mut hit = false;
                for s in self
                    .sessions
                    .iter_mut()
                    .filter(|s| s.exe_name.eq_ignore_ascii_case(exe_name))
                {
                    s.muted = *muted;
                    hit = true;
                }
                if !hit {
                    return Err(AudioError::NotFound(exe_name.clone()));
                }
            }
        }
        Ok(())
    }
}

/// What the profiles changed, so it can be put back. Only things a profile actually touched
/// are recorded. Saved as `restore-point.json` so a crash does not leave the machine altered.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RestorePoint {
    #[serde(default)]
    pub default_render: RoleDefaults,
    #[serde(default)]
    pub default_capture: RoleDefaults,
    /// exe name -> (volume, muted) before the first profile touched it.
    pub app_volumes: HashMap<String, (f32, bool)>,
}

impl RestorePoint {
    pub fn is_empty(&self) -> bool {
        self.default_render.is_empty()
            && self.default_capture.is_empty()
            && self.app_volumes.is_empty()
    }

    fn slot(&mut self, flow: Flow) -> &mut RoleDefaults {
        match flow {
            Flow::Render => &mut self.default_render,
            Flow::Capture => &mut self.default_capture,
        }
    }

    fn slot_ref(&self, flow: Flow) -> &RoleDefaults {
        match flow {
            Flow::Render => &self.default_render,
            Flow::Capture => &self.default_capture,
        }
    }

    /// Actions that put everything back, skipping what already matches `state`.
    pub fn restore_actions(&self, state: &AudioState) -> Vec<AudioAction> {
        let mut out = Vec::new();
        for flow in [Flow::Render, Flow::Capture] {
            out.extend(plan_role_restore(
                flow,
                self.slot_ref(flow),
                &state.role_defaults(flow),
            ));
        }
        let mut exes: Vec<_> = self.app_volumes.keys().collect();
        exes.sort();
        for exe in exes {
            let (vol, muted) = self.app_volumes[exe];
            volume_diff(state, exe, Some(vol), Some(muted), &mut out);
        }
        out
    }
}

/// Pushes the actions needed so every session of `exe` has the wanted volume / mute.
fn volume_diff(
    state: &AudioState,
    exe: &str,
    vol: Option<f32>,
    muted: Option<bool>,
    out: &mut Vec<AudioAction>,
) {
    let sessions: Vec<_> = state
        .sessions
        .iter()
        .filter(|s| s.exe_name.eq_ignore_ascii_case(exe))
        .collect();
    if let Some(v) = vol
        && sessions
            .iter()
            .any(|s| (s.volume - v).abs() > VOLUME_EPSILON)
    {
        out.push(AudioAction::SetAppVolume {
            exe_name: exe.to_string(),
            volume: v,
        });
    }
    if let Some(m) = muted
        && sessions.iter().any(|s| s.muted != m)
    {
        out.push(AudioAction::SetAppMute {
            exe_name: exe.to_string(),
            muted: m,
        });
    }
}

struct ActiveProfile {
    /// Definition at activation; used when the profile was deleted meanwhile.
    snapshot: AudioProfile,
    /// (exe, pid) sessions already given this profile's volume.
    applied: HashSet<(String, u32)>,
}

fn current<'a>(a: &'a ActiveProfile, profiles: &'a [AudioProfile]) -> &'a AudioProfile {
    profiles
        .iter()
        .find(|p| p.id == a.snapshot.id)
        .unwrap_or(&a.snapshot)
}

fn device_of(p: &AudioProfile, flow: Flow) -> Option<&String> {
    match flow {
        Flow::Render => p.output.as_ref(),
        Flow::Capture => p.input.as_ref(),
    }
}

const FLOWS: [Flow; 2] = [Flow::Render, Flow::Capture];

/// Decides what to change when profiles turn on and off. Holds no OS state.
///
/// - A profile's device is set when it activates; its app volumes are set once per session
///   (exe + pid), so manual tweaks while playing are not overwritten.
/// - Later activated profiles win over earlier ones.
/// - On deactivation of a `restore_on_exit` profile, what it touched goes back to the value
///   of the remaining profiles, or to the recorded original when none remain.
#[derive(Default)]
pub struct ProfileEngine {
    active: Vec<ActiveProfile>,
    base: RestorePoint,
}

impl ProfileEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self, id: &str) -> bool {
        self.active.iter().any(|a| a.snapshot.id == id)
    }

    /// Active profile ids in activation order.
    pub fn active_ids(&self) -> Vec<String> {
        self.active.iter().map(|a| a.snapshot.id.clone()).collect()
    }

    /// What to persist while something is active; `None` when there is nothing to restore.
    pub fn restore_point(&self) -> Option<&RestorePoint> {
        (!self.active.is_empty() && !self.base.is_empty()).then_some(&self.base)
    }

    pub fn activate(
        &mut self,
        id: &str,
        state: &AudioState,
        profiles: &[AudioProfile],
    ) -> Vec<AudioAction> {
        let Some(p) = profiles.iter().find(|p| p.id == id && p.enabled) else {
            return Vec::new();
        };
        if self.is_active(id) {
            return Vec::new();
        }
        self.active.push(ActiveProfile {
            snapshot: p.clone(),
            applied: HashSet::new(),
        });
        let mut out = Vec::new();
        for flow in FLOWS {
            let Some(dev) = device_of(p, flow) else {
                continue;
            };
            let cur = state.default_id(flow);
            if cur != Some(dev.as_str()) {
                if self.base.slot(flow).is_empty() {
                    *self.base.slot(flow) = state.role_defaults(flow);
                }
                out.push(AudioAction::SetDefault {
                    device_id: dev.clone(),
                    flow,
                });
            }
        }
        out.extend(self.apply_volumes(state, profiles));
        out
    }

    pub fn deactivate(
        &mut self,
        id: &str,
        state: &AudioState,
        profiles: &[AudioProfile],
    ) -> Vec<AudioAction> {
        let Some(pos) = self.active.iter().position(|a| a.snapshot.id == id) else {
            return Vec::new();
        };
        let removed = self.active.remove(pos);
        let p = current(&removed, profiles).clone();
        let mut out = Vec::new();
        if p.restore_on_exit {
            for flow in FLOWS {
                if device_of(&p, flow).is_none() {
                    continue;
                }
                // A profile that is still active set all roles to its device; the recorded
                // original keeps each role's own device.
                let target = self
                    .active
                    .iter()
                    .rev()
                    .find_map(|a| device_of(current(a, profiles), flow))
                    .map_or_else(
                        || self.base.slot_ref(flow).clone(),
                        |d| RoleDefaults::all(d.as_str()),
                    );
                out.extend(plan_role_restore(flow, &target, &state.role_defaults(flow)));
            }
            for av in &p.volumes {
                let exe = av.exe_name.to_lowercase();
                let remaining: Vec<&AppVolume> = self
                    .active
                    .iter()
                    .filter_map(|a| {
                        current(a, profiles)
                            .volumes
                            .iter()
                            .find(|v| v.exe_name.eq_ignore_ascii_case(&exe))
                    })
                    .collect();
                let base = self.base.app_volumes.get(&exe).copied();
                let vol = remaining.last().map(|v| v.volume).or(base.map(|b| b.0));
                let muted = remaining
                    .iter()
                    .rev()
                    .find_map(|v| v.muted)
                    .or(base.map(|b| b.1));
                volume_diff(state, &exe, vol, muted, &mut out);
            }
        } else {
            // This profile's changes are meant to stay: they become the new original.
            for flow in FLOWS {
                if let Some(d) = device_of(&p, flow) {
                    *self.base.slot(flow) = RoleDefaults::all(d.as_str());
                }
            }
            for av in &p.volumes {
                if let Some(e) = self.base.app_volumes.get_mut(&av.exe_name.to_lowercase()) {
                    e.0 = av.volume.clamp(0.0, 1.0);
                    if let Some(m) = av.muted {
                        e.1 = m;
                    }
                }
            }
        }
        if self.active.is_empty() {
            self.base = RestorePoint::default();
        }
        out
    }

    /// Deactivates everything, newest first (shutdown).
    pub fn deactivate_all(
        &mut self,
        state: &AudioState,
        profiles: &[AudioProfile],
    ) -> Vec<AudioAction> {
        let mut out = Vec::new();
        for id in self.active_ids().into_iter().rev() {
            out.extend(self.deactivate(&id, state, profiles));
        }
        out
    }

    /// Call every poll: gives the volume of active profiles to sessions seen for the first time.
    pub fn reconcile(&mut self, state: &AudioState, profiles: &[AudioProfile]) -> Vec<AudioAction> {
        self.apply_volumes(state, profiles)
    }

    fn apply_volumes(&mut self, state: &AudioState, profiles: &[AudioProfile]) -> Vec<AudioAction> {
        let mut out = Vec::new();
        for i in 0..self.active.len() {
            let volumes = current(&self.active[i], profiles).volumes.clone();
            for av in volumes {
                let exe = av.exe_name.to_lowercase();
                for s in state
                    .sessions
                    .iter()
                    .filter(|s| s.exe_name.to_lowercase() == exe)
                {
                    if !self.active[i].applied.insert((exe.clone(), s.pid)) {
                        continue;
                    }
                    self.base
                        .app_volumes
                        .entry(exe.clone())
                        .or_insert((s.volume, s.muted));
                    out.push(AudioAction::SetAppVolume {
                        exe_name: exe.clone(),
                        volume: av.volume.clamp(0.0, 1.0),
                    });
                    if let Some(m) = av.muted {
                        out.push(AudioAction::SetAppMute {
                            exe_name: exe.clone(),
                            muted: m,
                        });
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: &str, flow: Flow, def: bool) -> AudioDevice {
        AudioDevice {
            id: id.into(),
            name: id.into(),
            flow,
            is_default: def,
        }
    }
    fn sess(pid: u32, exe: &str, vol: f32) -> AudioSession {
        AudioSession {
            pid,
            exe_name: exe.into(),
            display_name: exe.into(),
            device_id: "hs".into(),
            volume: vol,
            muted: false,
        }
    }
    fn state() -> AudioState {
        AudioState {
            devices: vec![
                dev("hs", Flow::Render, true),
                dev("spk", Flow::Render, false),
                dev("mon", Flow::Render, false),
                dev("mic", Flow::Capture, true),
                dev("mic2", Flow::Capture, false),
            ],
            sessions: vec![sess(10, "discord.exe", 0.62), sess(11, "chrome.exe", 0.8)],
            ..AudioState::default()
        }
    }
    fn profile(
        id: &str,
        output: Option<&str>,
        vols: &[(&str, f32)],
        restore: bool,
    ) -> AudioProfile {
        AudioProfile {
            id: id.into(),
            name: id.into(),
            enabled: true,
            trigger: Trigger::Exe(format!("{id}.exe")),
            output: output.map(Into::into),
            input: None,
            volumes: vols
                .iter()
                .map(|(e, v)| AppVolume {
                    exe_name: (*e).into(),
                    volume: *v,
                    muted: None,
                })
                .collect(),
            restore_on_exit: restore,
        }
    }
    fn run(st: &mut AudioState, actions: &[AudioAction]) {
        for a in actions {
            st.apply_action(a).unwrap();
        }
    }
    fn render_default(st: &AudioState) -> String {
        st.default_device(Flow::Render).unwrap().id.clone()
    }
    fn vol(st: &AudioState, exe: &str) -> f32 {
        st.sessions
            .iter()
            .find(|s| s.exe_name == exe)
            .unwrap()
            .volume
    }

    #[test]
    fn activate_changes_device_and_volume() {
        let mut st = state();
        let ps = [profile("game", Some("spk"), &[("discord.exe", 0.4)], true)];
        let mut e = ProfileEngine::new();
        let a = e.activate("game", &st, &ps);
        assert_eq!(
            a,
            [
                AudioAction::SetDefault {
                    device_id: "spk".into(),
                    flow: Flow::Render
                },
                AudioAction::SetAppVolume {
                    exe_name: "discord.exe".into(),
                    volume: 0.4
                }
            ]
        );
        let rp = e.restore_point().unwrap();
        assert_eq!(rp.default_render, RoleDefaults::all("hs"));
        assert_eq!(rp.app_volumes["discord.exe"], (0.62, false));
        run(&mut st, &a);
        assert!(e.activate("game", &st, &ps).is_empty(), "already active");
        assert_eq!(e.active_ids(), ["game"]);
    }

    #[test]
    fn device_already_default_is_not_touched() {
        let st = state();
        let ps = [profile("g", Some("hs"), &[], true)];
        let mut e = ProfileEngine::new();
        assert!(e.activate("g", &st, &ps).is_empty());
        assert!(e.deactivate("g", &st, &ps).is_empty());
    }

    #[test]
    fn capture_device() {
        let mut st = state();
        let mut p = profile("g", None, &[], true);
        p.input = Some("mic2".into());
        let ps = [p];
        let mut e = ProfileEngine::new();
        let a = e.activate("g", &st, &ps);
        assert_eq!(
            a,
            [AudioAction::SetDefault {
                device_id: "mic2".into(),
                flow: Flow::Capture
            }]
        );
        run(&mut st, &a);
        let b = e.deactivate("g", &st, &ps);
        assert_eq!(
            b,
            [AudioAction::SetDefault {
                device_id: "mic".into(),
                flow: Flow::Capture
            }]
        );
    }

    #[test]
    fn late_session_is_set_when_it_appears() {
        let mut st = state();
        let ps = [profile("g", None, &[("spotify.exe", 0.3)], true)];
        let mut e = ProfileEngine::new();
        assert!(e.activate("g", &st, &ps).is_empty());
        assert!(e.reconcile(&st, &ps).is_empty());
        st.sessions.push(sess(20, "spotify.exe", 0.5));
        let a = e.reconcile(&st, &ps);
        assert_eq!(
            a,
            [AudioAction::SetAppVolume {
                exe_name: "spotify.exe".into(),
                volume: 0.3
            }]
        );
        assert_eq!(
            e.restore_point().unwrap().app_volumes["spotify.exe"],
            (0.5, false)
        );
        run(&mut st, &a);
        assert!(e.reconcile(&st, &ps).is_empty(), "set only once");
        // Another process of the same app is a new session.
        st.sessions.push(sess(21, "spotify.exe", 1.0));
        assert_eq!(e.reconcile(&st, &ps).len(), 1);
    }

    #[test]
    fn manual_changes_survive_until_exit() {
        let mut st = state();
        let ps = [profile("g", None, &[("discord.exe", 0.4)], true)];
        let mut e = ProfileEngine::new();
        let a = e.activate("g", &st, &ps);
        run(&mut st, &a);
        st.sessions[0].volume = 0.9; // user drags the slider
        assert!(e.reconcile(&st, &ps).is_empty());
        let b = e.deactivate("g", &st, &ps);
        run(&mut st, &b);
        assert!((vol(&st, "discord.exe") - 0.62).abs() < 1e-6);
        assert!(e.restore_point().is_none());
    }

    #[test]
    fn mute_is_applied_and_restored() {
        let mut st = state();
        let mut p = profile("g", None, &[("discord.exe", 0.4)], true);
        p.volumes[0].muted = Some(true);
        let ps = [p];
        let mut e = ProfileEngine::new();
        let a = e.activate("g", &st, &ps);
        assert!(a.contains(&AudioAction::SetAppMute {
            exe_name: "discord.exe".into(),
            muted: true
        }));
        run(&mut st, &a);
        assert!(st.sessions[0].muted);
        let b = e.deactivate("g", &st, &ps);
        run(&mut st, &b);
        assert!(!st.sessions[0].muted);
    }

    fn overlap_setup() -> (AudioState, [AudioProfile; 2], ProfileEngine) {
        let mut st = state();
        let ps = [
            profile("a", Some("spk"), &[("discord.exe", 0.4)], true),
            profile("b", Some("mon"), &[("discord.exe", 0.2)], true),
        ];
        let mut e = ProfileEngine::new();
        let x = e.activate("a", &st, &ps);
        run(&mut st, &x);
        let y = e.activate("b", &st, &ps);
        run(&mut st, &y);
        assert_eq!(render_default(&st), "mon");
        assert!((vol(&st, "discord.exe") - 0.2).abs() < 1e-6);
        (st, ps, e)
    }

    #[test]
    fn overlapping_newest_off_first() {
        let (mut st, ps, mut e) = overlap_setup();
        let x = e.deactivate("b", &st, &ps);
        run(&mut st, &x);
        assert_eq!(render_default(&st), "spk");
        assert!((vol(&st, "discord.exe") - 0.4).abs() < 1e-6);
        let y = e.deactivate("a", &st, &ps);
        run(&mut st, &y);
        assert_eq!(render_default(&st), "hs");
        assert!((vol(&st, "discord.exe") - 0.62).abs() < 1e-6);
        assert!(e.active_ids().is_empty());
    }

    #[test]
    fn overlapping_oldest_off_first() {
        let (mut st, ps, mut e) = overlap_setup();
        let x = e.deactivate("a", &st, &ps);
        assert!(x.is_empty(), "b still wins: {x:?}");
        let y = e.deactivate("b", &st, &ps);
        run(&mut st, &y);
        assert_eq!(render_default(&st), "hs");
        assert!((vol(&st, "discord.exe") - 0.62).abs() < 1e-6);
    }

    #[test]
    fn deactivate_all_restores() {
        let (mut st, ps, mut e) = overlap_setup();
        let x = e.deactivate_all(&st, &ps);
        run(&mut st, &x);
        assert_eq!(render_default(&st), "hs");
        assert!((vol(&st, "discord.exe") - 0.62).abs() < 1e-6);
    }

    #[test]
    fn profile_without_restore_keeps_changes() {
        let mut st = state();
        let ps = [profile("g", Some("spk"), &[("discord.exe", 0.4)], false)];
        let mut e = ProfileEngine::new();
        let a = e.activate("g", &st, &ps);
        run(&mut st, &a);
        assert!(e.deactivate("g", &st, &ps).is_empty());
        assert_eq!(render_default(&st), "spk");
        assert!(e.restore_point().is_none());
    }

    #[test]
    fn non_restoring_profile_becomes_base_for_the_rest() {
        let mut st = state();
        let ps = [
            profile("keep", Some("spk"), &[], false),
            profile("tmp", Some("mon"), &[], true),
        ];
        let mut e = ProfileEngine::new();
        let a = e.activate("keep", &st, &ps);
        run(&mut st, &a);
        let b = e.activate("tmp", &st, &ps);
        run(&mut st, &b);
        assert!(e.deactivate("keep", &st, &ps).is_empty());
        let c = e.deactivate("tmp", &st, &ps);
        assert_eq!(
            c,
            [AudioAction::SetDefault {
                device_id: "spk".into(),
                flow: Flow::Render
            }]
        );
    }

    #[test]
    fn disabled_and_unknown_profiles_are_ignored() {
        let st = state();
        let mut p = profile("g", Some("spk"), &[], true);
        p.enabled = false;
        let ps = [p];
        let mut e = ProfileEngine::new();
        assert!(e.activate("g", &st, &ps).is_empty());
        assert!(e.activate("nope", &st, &ps).is_empty());
        assert!(e.active_ids().is_empty());
        assert!(e.deactivate("g", &st, &ps).is_empty());
    }

    #[test]
    fn deleted_profile_still_restores_from_snapshot() {
        let mut st = state();
        let ps = [profile("g", Some("spk"), &[], true)];
        let mut e = ProfileEngine::new();
        let a = e.activate("g", &st, &ps);
        run(&mut st, &a);
        let b = e.deactivate("g", &st, &[]);
        run(&mut st, &b);
        assert_eq!(render_default(&st), "hs");
    }

    #[test]
    fn restore_point_round_trip_and_recovery() {
        let mut st = state();
        let ps = [profile("g", Some("spk"), &[("discord.exe", 0.4)], true)];
        let mut e = ProfileEngine::new();
        let a = e.activate("g", &st, &ps);
        run(&mut st, &a);
        let rp = e.restore_point().unwrap().clone();
        let json = serde_json::to_string(&rp).unwrap();
        let back: RestorePoint = serde_json::from_str(&json).unwrap();
        assert_eq!(back, rp);
        // The app died: a fresh start restores from the file alone.
        let fix = back.restore_actions(&st);
        run(&mut st, &fix);
        assert_eq!(render_default(&st), "hs");
        assert!((vol(&st, "discord.exe") - 0.62).abs() < 1e-6);
        assert!(back.restore_actions(&st).is_empty());
    }

    /// Speakers for everything but calls, which go to the headset.
    fn split_state() -> AudioState {
        let mut st = state();
        for d in &mut st.devices {
            if d.flow == Flow::Render {
                d.is_default = d.id == "spk";
            }
        }
        st.roles.insert(
            Flow::Render,
            RoleDefaults {
                console: Some("spk".into()),
                multimedia: Some("spk".into()),
                communications: Some("hs".into()),
            },
        );
        st
    }

    #[test]
    fn restore_puts_each_role_back_on_its_own_device() {
        let mut st = split_state();
        let before = st.role_defaults(Flow::Render);
        let ps = [profile("g", Some("mon"), &[], true)];
        let mut e = ProfileEngine::new();
        let a = e.activate("g", &st, &ps);
        run(&mut st, &a);
        assert_eq!(st.role_defaults(Flow::Render), RoleDefaults::all("mon"));
        assert_eq!(e.restore_point().unwrap().default_render, before);
        let off = e.deactivate("g", &st, &ps);
        // The calls device is not overwritten with the speakers.
        assert!(!off.is_empty());
        run(&mut st, &off);
        assert_eq!(st.role_defaults(Flow::Render), before);
        assert_eq!(render_default(&st), "spk");
        assert!(e.restore_point().is_none());
    }

    #[test]
    fn crash_recovery_restores_each_role_from_the_file() {
        let mut st = split_state();
        let ps = [profile("g", Some("mon"), &[], true)];
        let mut e = ProfileEngine::new();
        let a = e.activate("g", &st, &ps);
        run(&mut st, &a);
        let json = serde_json::to_string(e.restore_point().unwrap()).unwrap();
        let back: RestorePoint = serde_json::from_str(&json).unwrap();
        let fix = back.restore_actions(&st);
        run(&mut st, &fix);
        assert_eq!(
            st.role_defaults(Flow::Render),
            back.default_render,
            "back to the original roles"
        );
        assert_eq!(
            st.role_defaults(Flow::Render).communications.as_deref(),
            Some("hs")
        );
        assert!(back.restore_actions(&st).is_empty());
    }

    #[test]
    fn plan_touches_only_roles_that_differ() {
        let t = RoleDefaults {
            console: Some("a".into()),
            multimedia: Some("a".into()),
            communications: Some("b".into()),
        };
        let all = RoleDefaults::all("x");
        // Nothing to do when it already matches, or when there is no target.
        assert!(plan_role_restore(Flow::Render, &t, &t).is_empty());
        assert!(plan_role_restore(Flow::Render, &RoleDefaults::default(), &all).is_empty());
        // Three roles, three different devices: per role.
        let plan = plan_role_restore(Flow::Render, &t, &all);
        assert_eq!(
            plan,
            [
                AudioAction::SetDefaultRole {
                    device_id: "a".into(),
                    flow: Flow::Render,
                    role: Role::Console
                },
                AudioAction::SetDefaultRole {
                    device_id: "a".into(),
                    flow: Flow::Render,
                    role: Role::Multimedia
                },
                AudioAction::SetDefaultRole {
                    device_id: "b".into(),
                    flow: Flow::Render,
                    role: Role::Communications
                },
            ]
        );
        // Only communications moved: only it is put back.
        let mut cur = t.clone();
        cur.communications = Some("x".into());
        assert_eq!(
            plan_role_restore(Flow::Capture, &t, &cur),
            [AudioAction::SetDefaultRole {
                device_id: "b".into(),
                flow: Flow::Capture,
                role: Role::Communications
            }]
        );
        // One device for all three, all differing: one SetDefault.
        assert_eq!(
            plan_role_restore(Flow::Render, &RoleDefaults::all("a"), &all),
            [AudioAction::SetDefault {
                device_id: "a".into(),
                flow: Flow::Render
            }]
        );
    }

    #[test]
    fn restore_point_from_the_old_format_still_loads_and_restores() {
        // Written before the roles were split: one id (or null) per flow.
        let old = r#"{"default_render":"hs","default_capture":null,"app_volumes":{"discord.exe":[0.62,false]}}"#;
        let rp: RestorePoint = serde_json::from_str(old).unwrap();
        assert_eq!(rp.default_render, RoleDefaults::all("hs"));
        assert!(rp.default_capture.is_empty());
        assert!(!rp.is_empty());
        let mut st = state();
        st.apply_action(&AudioAction::SetDefault {
            device_id: "spk".into(),
            flow: Flow::Render,
        })
        .unwrap();
        let fix = rp.restore_actions(&st);
        run(&mut st, &fix);
        assert_eq!(render_default(&st), "hs");
        assert_eq!(st.role_defaults(Flow::Render), RoleDefaults::all("hs"));
        // A missing flow, and a capture id, also load.
        let rp: RestorePoint =
            serde_json::from_str(r#"{"default_capture":"mic","app_volumes":{}}"#).unwrap();
        assert_eq!(rp.default_capture, RoleDefaults::all("mic"));
        assert!(rp.default_render.is_empty() && rp.app_volumes.is_empty());
    }

    #[test]
    fn set_default_role_moves_only_that_role() {
        let mut st = state();
        st.apply_action(&AudioAction::SetDefaultRole {
            device_id: "spk".into(),
            flow: Flow::Render,
            role: Role::Communications,
        })
        .unwrap();
        let r = st.role_defaults(Flow::Render);
        assert_eq!(r.communications.as_deref(), Some("spk"));
        assert_eq!(r.console.as_deref(), Some("hs"));
        assert_eq!(render_default(&st), "hs");
        assert!(
            st.apply_action(&AudioAction::SetDefaultRole {
                device_id: "mic".into(),
                flow: Flow::Render,
                role: Role::Console,
            })
            .is_err()
        );
    }
}
