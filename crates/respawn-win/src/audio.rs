//! Per-app volume, output / input devices and default-device switching on top of the Windows
//! Core Audio APIs.
//!
//! COM threading: [`WinAudio`] holds no COM object. Every `state()` / `apply()` call initialises
//! COM (MTA) on the calling thread, creates what it needs, and drops it all before returning,
//! so the backend is `Send` and works from whichever thread the service calls it on.

use respawn_core::audio::{AudioAction, AudioBackend, AudioError, AudioState};

#[derive(Debug, Default)]
pub struct WinAudio;

impl WinAudio {
    pub fn new() -> Self {
        WinAudio
    }
}

impl AudioBackend for WinAudio {
    fn state(&mut self) -> Result<AudioState, AudioError> {
        imp::state()
    }

    fn apply(&mut self, action: &AudioAction) -> Result<(), AudioError> {
        imp::apply(action)
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn state() -> Result<AudioState, AudioError> {
        Err(AudioError::Backend("audio needs Windows".into()))
    }

    pub fn apply(_action: &AudioAction) -> Result<(), AudioError> {
        Err(AudioError::Backend("audio needs Windows".into()))
    }
}

#[cfg(windows)]
mod imp {
    use std::path::Path;

    use respawn_core::audio::{
        AudioAction, AudioDevice, AudioError, AudioSession, AudioState, Flow, ROLES, Role,
        RoleDefaults,
    };
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Media::Audio::{
        DEVICE_STATE_ACTIVE, EDataFlow, ERole, IAudioSessionControl2, IAudioSessionManager2,
        IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eCapture,
        eCommunications, eConsole, eMultimedia, eRender,
    };
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
    use windows::core::{HSTRING, Interface, PCWSTR};

    use crate::com::{Apartment, ComGuard};
    use crate::policy_config::PolicyConfig;
    use crate::proc;

    /// `AUDCLNT_S_NO_SINGLE_PROCESS`: the session mixes several processes, so it has no pid.
    const NO_SINGLE_PROCESS: i32 = 0x0889_000D;

    fn backend<E: std::fmt::Display>(what: &str, e: E) -> AudioError {
        AudioError::Backend(format!("{what}: {e}"))
    }

    struct Device {
        id: String,
        name: String,
        raw: IMMDevice,
    }

    fn data_flow(flow: Flow) -> EDataFlow {
        match flow {
            Flow::Render => eRender,
            Flow::Capture => eCapture,
        }
    }

    fn enumerator() -> Result<IMMDeviceEnumerator, AudioError> {
        // SAFETY: COM is initialised by the caller's guard.
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|e| backend("MMDeviceEnumerator", e))
    }

    fn device_id(dev: &IMMDevice) -> Option<String> {
        // SAFETY: the returned string is owned by us and freed with `CoTaskMemFree`.
        unsafe {
            let p = dev.GetId().ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0.cast()));
            s
        }
    }

    fn friendly_name(dev: &IMMDevice) -> Option<String> {
        // SAFETY: plain COM calls on live interfaces.
        let value = unsafe {
            let store = dev.OpenPropertyStore(STGM_READ).ok()?;
            store.GetValue(&PKEY_Device_FriendlyName).ok()?
        };
        let name = value.to_string();
        (!name.trim().is_empty()).then_some(name)
    }

    fn devices(en: &IMMDeviceEnumerator, flow: Flow) -> Vec<Device> {
        // SAFETY: plain COM calls on live interfaces.
        let list = match unsafe { en.EnumAudioEndpoints(data_flow(flow), DEVICE_STATE_ACTIVE) } {
            Ok(l) => l,
            Err(e) => {
                log::warn!("EnumAudioEndpoints({flow:?}) failed: {e}");
                return Vec::new();
            }
        };
        // SAFETY: as above.
        let count = unsafe { list.GetCount() }.unwrap_or(0);
        let mut out = Vec::new();
        for i in 0..count {
            // SAFETY: `i < count`.
            let Ok(raw) = (unsafe { list.Item(i) }) else {
                continue;
            };
            let Some(id) = device_id(&raw) else {
                continue;
            };
            let name = friendly_name(&raw).unwrap_or_else(|| id.clone());
            out.push(Device { id, name, raw });
        }
        out
    }

    fn role_of(role: Role) -> ERole {
        match role {
            Role::Console => eConsole,
            Role::Multimedia => eMultimedia,
            Role::Communications => eCommunications,
        }
    }

    fn default_id(en: &IMMDeviceEnumerator, flow: Flow, role: Role) -> Option<String> {
        // SAFETY: plain COM call.
        let dev = unsafe { en.GetDefaultAudioEndpoint(data_flow(flow), role_of(role)) }.ok()?;
        device_id(&dev)
    }

    struct SessionHandle {
        info: AudioSession,
        volume: ISimpleAudioVolume,
    }

    fn exe_name_of(pid: u32) -> String {
        proc::image_path(pid)
            .as_deref()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().to_lowercase())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("pid-{pid}"))
    }

    fn display_name_of(ctl: &IAudioSessionControl2, exe_name: &str) -> String {
        // SAFETY: the returned string is owned by us and freed with `CoTaskMemFree`.
        let from_session = unsafe {
            ctl.GetDisplayName().ok().and_then(|p| {
                let s = p.to_string().ok();
                CoTaskMemFree(Some(p.0.cast()));
                s
            })
        };
        match from_session {
            Some(s) if !s.trim().is_empty() => s,
            _ => exe_name
                .strip_suffix(".exe")
                .unwrap_or(exe_name)
                .to_string(),
        }
    }

    /// One session's identity, or `None` for system sounds, multi-process sessions and
    /// anything that errors.
    fn open_session(ctl2: &IAudioSessionControl2, device_id: &str) -> Option<SessionHandle> {
        // SAFETY: plain COM calls on live interfaces; `pid` is a valid out parameter.
        unsafe {
            if ctl2.IsSystemSoundsSession() == windows::Win32::Foundation::S_OK {
                return None;
            }
            let mut pid = 0u32;
            let hr = (Interface::vtable(ctl2).GetProcessId)(Interface::as_raw(ctl2), &mut pid);
            if hr.is_err() || hr.0 == NO_SINGLE_PROCESS || pid == 0 {
                return None;
            }
            let volume: ISimpleAudioVolume = ctl2.cast().ok()?;
            let exe_name = exe_name_of(pid);
            let info = AudioSession {
                pid,
                display_name: display_name_of(ctl2, &exe_name),
                exe_name,
                device_id: device_id.to_string(),
                volume: volume.GetMasterVolume().unwrap_or(1.0),
                muted: volume.GetMute().map(|b| b.as_bool()).unwrap_or(false),
            };
            Some(SessionHandle { info, volume })
        }
    }

    fn sessions_of(dev: &Device) -> Vec<SessionHandle> {
        // SAFETY: plain COM calls on live interfaces.
        unsafe {
            let mgr: IAudioSessionManager2 = match dev.raw.Activate(CLSCTX_ALL, None) {
                Ok(m) => m,
                Err(e) => {
                    log::debug!("no session manager for {}: {e}", dev.name);
                    return Vec::new();
                }
            };
            let Ok(list) = mgr.GetSessionEnumerator() else {
                return Vec::new();
            };
            let count = list.GetCount().unwrap_or(0);
            let mut out = Vec::new();
            for i in 0..count {
                let Ok(ctl) = list.GetSession(i) else {
                    continue;
                };
                let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                if let Some(s) = open_session(&ctl2, &dev.id) {
                    out.push(s);
                }
            }
            out
        }
    }

    fn all_sessions(en: &IMMDeviceEnumerator) -> Vec<SessionHandle> {
        devices(en, Flow::Render)
            .iter()
            .flat_map(sessions_of)
            .collect()
    }

    pub fn state() -> Result<AudioState, AudioError> {
        let _com = ComGuard::init(Apartment::Multi);
        let en = enumerator()?;
        let mut state = AudioState::default();
        for flow in [Flow::Render, Flow::Capture] {
            let mut roles = RoleDefaults::default();
            for role in ROLES {
                roles.set(role, default_id(&en, flow, role));
            }
            // `is_default` is the console role, as before.
            let default = roles.console.clone();
            state.roles.insert(flow, roles);
            for d in devices(&en, flow) {
                state.devices.push(AudioDevice {
                    is_default: default.as_deref() == Some(d.id.as_str()),
                    id: d.id,
                    name: d.name,
                    flow,
                });
            }
        }
        state.sessions = all_sessions(&en).into_iter().map(|s| s.info).collect();
        Ok(state)
    }

    /// Sets `roles` of `flow` to the device. Some roles failing is logged; all failing is an
    /// error.
    fn set_default(
        en: &IMMDeviceEnumerator,
        device_id: &str,
        flow: Flow,
        roles: &[Role],
    ) -> Result<(), AudioError> {
        if !devices(en, flow).iter().any(|d| d.id == device_id) {
            return Err(AudioError::NotFound(device_id.to_string()));
        }
        let policy = PolicyConfig::new().map_err(|e| backend("IPolicyConfig", e))?;
        let id = HSTRING::from(device_id);
        let mut failed = Vec::new();
        for role in roles {
            let r = role_of(*role);
            if let Err(e) = policy.set_default_endpoint(PCWSTR(id.as_ptr()), ERole(r.0)) {
                failed.push(format!("role {}: {e}", r.0));
            }
        }
        if failed.len() == roles.len() {
            return Err(AudioError::Backend(format!(
                "SetDefaultEndpoint failed ({})",
                failed.join("; ")
            )));
        }
        if !failed.is_empty() {
            log::warn!("SetDefaultEndpoint partly failed: {}", failed.join("; "));
        }
        Ok(())
    }

    pub fn apply(action: &AudioAction) -> Result<(), AudioError> {
        let _com = ComGuard::init(Apartment::Multi);
        let en = enumerator()?;
        match action {
            AudioAction::SetDefault { device_id, flow } => {
                set_default(&en, device_id, *flow, &ROLES)
            }
            AudioAction::SetDefaultRole {
                device_id,
                flow,
                role,
            } => set_default(&en, device_id, *flow, &[*role]),
            AudioAction::SetAppVolume { exe_name, volume } => {
                for_matching(&en, exe_name, |s| {
                    // SAFETY: plain COM call; a null event context is allowed.
                    unsafe {
                        s.volume
                            .SetMasterVolume(volume.clamp(0.0, 1.0), std::ptr::null())
                    }
                })
            }
            AudioAction::SetAppMute { exe_name, muted } => for_matching(&en, exe_name, |s| {
                // SAFETY: plain COM call; a null event context is allowed.
                unsafe { s.volume.SetMute(*muted, std::ptr::null()) }
            }),
        }
    }

    /// Runs `f` on every session of `exe` on every output device. No session at all is
    /// `NotFound`; some failing is logged; all failing is an error.
    fn for_matching(
        en: &IMMDeviceEnumerator,
        exe: &str,
        f: impl Fn(&SessionHandle) -> windows::core::Result<()>,
    ) -> Result<(), AudioError> {
        let hits: Vec<_> = all_sessions(en)
            .into_iter()
            .filter(|s| s.info.exe_name.eq_ignore_ascii_case(exe))
            .collect();
        if hits.is_empty() {
            return Err(AudioError::NotFound(exe.to_string()));
        }
        let mut ok = 0;
        let mut last_err = None;
        for s in &hits {
            match f(s) {
                Ok(()) => ok += 1,
                Err(e) => {
                    log::warn!("session {} (pid {}): {e}", s.info.exe_name, s.info.pid);
                    last_err = Some(e);
                }
            }
        }
        match (ok, last_err) {
            (0, Some(e)) => Err(backend(exe, e)),
            _ => Ok(()),
        }
    }
}
