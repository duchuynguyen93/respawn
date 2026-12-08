//! Game Mode backend: power plans, HDR, process list with windows, polite close, throttling and
//! relaunch. The pure parts (GUID and display id text, HDR bits) compile everywhere and are
//! tested on a Mac; the Win32 calls live in `imp`. Off Windows the backend sees nothing and
//! refuses to change anything.

use respawn_core::gamemode::{SysAction, SysError, SysState, SystemBackend};

/// The real [`SystemBackend`]. Holds no OS handles; every call opens and closes what it needs.
#[derive(Debug, Default)]
pub struct WinSystem {
    /// Display id -> monitor name from the last `state()`, to find a display again by name when
    /// its adapter LUID changed (reboot).
    #[cfg_attr(not(windows), allow(dead_code))]
    names: std::collections::HashMap<String, String>,
}

impl WinSystem {
    pub fn new() -> Self {
        Self::default()
    }
}

/// One display as Windows reports it, raw bits included (for the probe).
#[derive(Clone, Debug, PartialEq)]
pub struct DisplayDetail {
    pub id: String,
    pub name: String,
    /// `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO` bitfield, `None` when the query failed.
    pub raw: Option<u32>,
    pub supported: bool,
    pub enabled: bool,
}

/// Visible top-level windows per exe name (lowercase), most windows first.
pub fn window_counts() -> Vec<(String, usize)> {
    imp::window_counts()
}

/// Every active display with its raw advanced-colour bits.
pub fn display_details() -> Vec<DisplayDetail> {
    imp::display_details()
}

impl SystemBackend for WinSystem {
    fn state(&mut self) -> Result<SysState, SysError> {
        let state = imp::state()?;
        self.names = state
            .displays
            .iter()
            .map(|d| (d.id.clone(), d.name.clone()))
            .collect();
        Ok(state)
    }

    fn apply(&mut self, action: &SysAction) -> Result<(), SysError> {
        imp::apply(action, &self.names)
    }
}

// ---- pure helpers -------------------------------------------------------------------------

/// `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`, lowercase, no braces.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn guid_to_string(g: u128) -> String {
    let h = format!("{g:032x}");
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// Inverse of [`guid_to_string`]; braces and upper case are accepted.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn parse_guid(s: &str) -> Option<u128> {
    let s = s.trim().trim_matches(['{', '}']);
    let parts: Vec<&str> = s.split('-').collect();
    let lens = [8, 4, 4, 4, 12];
    if parts.len() != 5 || parts.iter().zip(lens).any(|(p, l)| p.len() != l) {
        return None;
    }
    if !parts
        .iter()
        .all(|p| p.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return None;
    }
    u128::from_str_radix(&parts.concat(), 16).ok()
}

/// `<LUID high hex>:<LUID low hex>:<target id decimal>`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn display_id(luid_high: i32, luid_low: u32, target: u32) -> String {
    format!("{:x}:{luid_low:x}:{target}", luid_high as u32)
}

/// (high, low, target) back out of a display id.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn parse_display_id(id: &str) -> Option<(i32, u32, u32)> {
    let mut it = id.split(':');
    let high = u32::from_str_radix(it.next()?, 16).ok()?;
    let low = u32::from_str_radix(it.next()?, 16).ok()?;
    let target = it.next()?.parse().ok()?;
    if it.next().is_some() {
        return None;
    }
    Some((high as i32, low, target))
}

const HDR_SUPPORTED: u32 = 1;
const HDR_ENABLED: u32 = 1 << 1;
const HDR_WIDE_COLOR_ENFORCED: u32 = 1 << 2;

/// (supported, enabled) from the `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO` bitfield (wingdi.h):
/// bit 0 supported, bit 1 enabled, bit 2 wide colour enforced (no real HDR).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn hdr_from_bits(raw: u32) -> (bool, bool) {
    let supported = raw & HDR_SUPPORTED != 0 && raw & HDR_WIDE_COLOR_ENFORCED == 0;
    (supported, supported && raw & HDR_ENABLED != 0)
}

/// How to find the display an old id meant: exact id, else the same monitor name (unique),
/// else the same target id (unique; the target id survives an adapter LUID change).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn match_display<'a>(
    wanted_id: &str,
    wanted_name: Option<&str>,
    present: &'a [(String, String)],
) -> Option<&'a str> {
    if let Some((id, _)) = present.iter().find(|(id, _)| id == wanted_id) {
        return Some(id);
    }
    let unique = |mut it: Box<dyn Iterator<Item = &'a (String, String)> + '_>| {
        let first = it.next()?;
        it.next().is_none().then_some(first.0.as_str())
    };
    if let Some(name) = wanted_name
        && let Some(id) = unique(Box::new(present.iter().filter(|(_, n)| n == name)))
    {
        return Some(id);
    }
    let target = parse_display_id(wanted_id)?.2;
    unique(Box::new(present.iter().filter(move |(id, _)| {
        parse_display_id(id).is_some_and(|p| p.2 == target)
    })))
}

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::path::Path;

    use respawn_core::gamemode::{Display, PowerPlan, SysAction, SysError, SysProc, SysState};
    use respawn_core::model::Launch;
    use windows::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
        DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE,
        DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo,
        GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
    };
    use windows::Win32::Foundation::{
        ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HLOCAL, HWND, LPARAM, LUID,
        LocalFree, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::System::Power::{
        ACCESS_SCHEME, PowerEnumerate, PowerGetActiveScheme, PowerReadFriendlyName,
        PowerSetActiveScheme,
    };
    use windows::Win32::System::Threading::{
        BELOW_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess,
        PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
        ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId,
        IsWindowVisible, PostMessageW, WM_CLOSE,
    };
    use windows::core::{BOOL, GUID};

    use super::*;
    use crate::proc::{self, OwnedHandle};

    fn fail(what: &str, e: impl std::fmt::Display) -> SysError {
        SysError::Failed(format!("{what}: {e}"))
    }

    pub fn state() -> Result<SysState, SysError> {
        let power_plans = power_plans();
        let displays = displays().into_iter().map(|d| d.display).collect();
        let with_window: std::collections::HashSet<u32> =
            top_level_windows().iter().map(|w| w.pid).collect();
        let processes = proc::list()
            .into_iter()
            .filter_map(|p| {
                let exe_name = p.exe.file_name()?.to_string_lossy().to_lowercase();
                Some(SysProc {
                    has_window: with_window.contains(&p.pid),
                    pid: p.pid,
                    exe: p.exe,
                    exe_name,
                })
            })
            .collect();
        Ok(SysState {
            power_plans,
            displays,
            processes,
        })
    }

    pub fn apply(action: &SysAction, names: &HashMap<String, String>) -> Result<(), SysError> {
        match action {
            SysAction::SetPowerPlan(guid) => set_power_plan(guid),
            SysAction::SetHdr { display_id, on } => set_hdr(display_id, *on, names),
            SysAction::CloseApp { pid } => close_app(*pid),
            SysAction::Throttle { pid, on } => throttle(*pid, *on),
            SysAction::Launch { exe } => launch(exe),
        }
    }

    // ---- power ----------------------------------------------------------------------------

    fn friendly_name(guid: &GUID) -> Option<String> {
        let mut size = 0u32;
        // SAFETY: a null buffer asks for the required size in bytes; `guid` outlives the call.
        let rc = unsafe { PowerReadFriendlyName(None, Some(guid), None, None, None, &mut size) };
        if rc != ERROR_SUCCESS || size < 2 {
            return None;
        }
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        let mut size = (buf.len() * 2) as u32;
        // SAFETY: `buf` is valid for `size` bytes; `size` is updated by the call.
        let rc = unsafe {
            PowerReadFriendlyName(
                None,
                Some(guid),
                None,
                None,
                Some(buf.as_mut_ptr().cast::<u8>()),
                &mut size,
            )
        };
        if rc != ERROR_SUCCESS {
            return None;
        }
        let units = &buf[..(size as usize / 2).min(buf.len())];
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        let name = String::from_utf16_lossy(&units[..end]);
        let name = name.trim();
        (!name.is_empty()).then(|| name.to_string())
    }

    fn active_scheme() -> Option<u128> {
        let mut ptr: *mut GUID = std::ptr::null_mut();
        // SAFETY: on success `ptr` points to a GUID allocated with LocalAlloc, freed below.
        let rc = unsafe { PowerGetActiveScheme(None, &mut ptr) };
        if rc != ERROR_SUCCESS || ptr.is_null() {
            return None;
        }
        // SAFETY: `ptr` is non-null and points to a valid GUID until it is freed.
        let g = unsafe { *ptr };
        // SAFETY: the buffer came from PowerGetActiveScheme, whose docs require LocalFree.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(ptr.cast::<c_void>())));
        }
        Some(g.to_u128())
    }

    fn power_plans() -> Vec<PowerPlan> {
        let active = active_scheme();
        let mut out = Vec::new();
        for index in 0u32..256 {
            let mut guid = GUID::zeroed();
            let mut size = size_of::<GUID>() as u32;
            // SAFETY: the buffer is a GUID, valid for `size` (16) bytes.
            let rc = unsafe {
                PowerEnumerate(
                    None,
                    None,
                    None,
                    ACCESS_SCHEME,
                    index,
                    Some((&mut guid as *mut GUID).cast::<u8>()),
                    &mut size,
                )
            };
            if rc == ERROR_NO_MORE_ITEMS {
                break;
            }
            if rc != ERROR_SUCCESS {
                log::warn!("PowerEnumerate({index}) failed with {}", rc.0);
                break;
            }
            let value = guid.to_u128();
            let text = guid_to_string(value);
            out.push(PowerPlan {
                name: friendly_name(&guid).unwrap_or_else(|| text.clone()),
                active: active == Some(value),
                guid: text,
            });
        }
        out
    }

    fn set_power_plan(guid: &str) -> Result<(), SysError> {
        let value = parse_guid(guid).ok_or_else(|| SysError::Failed(format!("bad GUID {guid}")))?;
        let guid = GUID::from_u128(value);
        // SAFETY: `guid` outlives the call.
        let rc = unsafe { PowerSetActiveScheme(None, Some(&guid)) };
        if rc == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(SysError::Failed(format!(
                "PowerSetActiveScheme failed with {}",
                rc.0
            )))
        }
    }

    // ---- displays -------------------------------------------------------------------------

    struct Target {
        display: Display,
        adapter: LUID,
        target: u32,
        raw: Option<u32>,
    }

    fn header(
        ty: windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_TYPE,
        size: usize,
        adapter: LUID,
        id: u32,
    ) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
        DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: ty,
            size: size as u32,
            adapterId: adapter,
            id,
        }
    }

    fn active_paths() -> Result<Vec<DISPLAYCONFIG_PATH_INFO>, SysError> {
        // The topology can change between the size query and the read; retry a few times.
        for _ in 0..4 {
            let (mut paths, mut modes) = (0u32, 0u32);
            // SAFETY: out parameters are valid.
            let rc = unsafe {
                GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes)
            };
            if rc != ERROR_SUCCESS {
                return Err(SysError::Failed(format!(
                    "GetDisplayConfigBufferSizes failed with {}",
                    rc.0
                )));
            }
            let mut path_buf = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
            let mut mode_buf = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
            // SAFETY: both buffers hold the element counts passed in.
            let rc = unsafe {
                QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut paths,
                    path_buf.as_mut_ptr(),
                    &mut modes,
                    mode_buf.as_mut_ptr(),
                    None,
                )
            };
            if rc == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if rc != ERROR_SUCCESS {
                return Err(SysError::Failed(format!(
                    "QueryDisplayConfig failed with {}",
                    rc.0
                )));
            }
            path_buf.truncate(paths as usize);
            return Ok(path_buf);
        }
        Err(SysError::Failed("display topology kept changing".into()))
    }

    fn target_name(adapter: LUID, id: u32) -> Option<String> {
        let mut info = DISPLAYCONFIG_TARGET_DEVICE_NAME {
            header: header(
                DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(),
                adapter,
                id,
            ),
            ..Default::default()
        };
        // SAFETY: `info` is a DISPLAYCONFIG_TARGET_DEVICE_NAME and header.size says so.
        let rc = unsafe { DisplayConfigGetDeviceInfo(&mut info.header) };
        if rc != 0 {
            return None;
        }
        let n = &info.monitorFriendlyDeviceName;
        let end = n.iter().position(|&u| u == 0).unwrap_or(n.len());
        let name = String::from_utf16_lossy(&n[..end]);
        let name = name.trim();
        (!name.is_empty()).then(|| name.to_string())
    }

    fn color_bits(adapter: LUID, id: u32) -> Option<u32> {
        let mut info = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
            header: header(
                DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(),
                adapter,
                id,
            ),
            ..Default::default()
        };
        // SAFETY: `info` is a DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO and header.size says so.
        let rc = unsafe { DisplayConfigGetDeviceInfo(&mut info.header) };
        if rc != 0 {
            return None;
        }
        // SAFETY: both union views are plain u32 and the call filled it in.
        Some(unsafe { info.Anonymous.value })
    }

    fn displays() -> Vec<Target> {
        let paths = match active_paths() {
            Ok(p) => p,
            Err(e) => {
                log::warn!("display query failed: {e}");
                return Vec::new();
            }
        };
        let mut out: Vec<Target> = Vec::new();
        for p in &paths {
            let (adapter, target) = (p.targetInfo.adapterId, p.targetInfo.id);
            let id = display_id(adapter.HighPart, adapter.LowPart, target);
            if out.iter().any(|t| t.display.id == id) {
                continue; // clone mode: two paths, one target
            }
            let raw = color_bits(adapter, target);
            let (hdr_supported, hdr_on) = raw.map_or((false, false), hdr_from_bits);
            out.push(Target {
                display: Display {
                    name: target_name(adapter, target)
                        .unwrap_or_else(|| format!("Display {target}")),
                    id,
                    hdr_supported,
                    hdr_on,
                },
                adapter,
                target,
                raw,
            });
        }
        out
    }

    pub fn display_details() -> Vec<DisplayDetail> {
        displays()
            .into_iter()
            .map(|t| DisplayDetail {
                id: t.display.id,
                name: t.display.name,
                raw: t.raw,
                supported: t.display.hdr_supported,
                enabled: t.display.hdr_on,
            })
            .collect()
    }

    fn set_hdr(id: &str, on: bool, names: &HashMap<String, String>) -> Result<(), SysError> {
        let all = displays();
        let present: Vec<(String, String)> = all
            .iter()
            .map(|t| (t.display.id.clone(), t.display.name.clone()))
            .collect();
        let found = match_display(id, names.get(id).map(String::as_str), &present)
            .and_then(|m| all.iter().find(|t| t.display.id == m))
            .ok_or_else(|| SysError::Failed(format!("no display {id}")))?;
        if !found.display.hdr_supported {
            return Err(SysError::Unsupported(format!(
                "{} has no HDR",
                found.display.name
            )));
        }
        let mut set = DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE {
            header: header(
                DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE,
                size_of::<DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE>(),
                found.adapter,
                found.target,
            ),
            ..Default::default()
        };
        set.Anonymous.value = u32::from(on); // bit 0: enableAdvancedColor
        // SAFETY: `set` is a DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE and header.size says so.
        let rc = unsafe { DisplayConfigSetDeviceInfo(&set.header) };
        if rc == 0 {
            Ok(())
        } else {
            Err(SysError::Failed(format!(
                "DisplayConfigSetDeviceInfo failed with {rc} for {}",
                found.display.name
            )))
        }
    }

    // ---- windows --------------------------------------------------------------------------

    struct TopWindow {
        hwnd: HWND,
        pid: u32,
    }

    unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the `&mut Vec<TopWindow>` passed by `top_level_windows`, alive and
        // not aliased for the whole EnumWindows call.
        let out = unsafe { &mut *(lparam.0 as *mut Vec<TopWindow>) };
        // SAFETY: plain FFI calls on a window handle EnumWindows just gave us.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1);
            }
            // GetWindow fails (null) when there is no owner; an owner means a dialog or tool window.
            if GetWindow(hwnd, GW_OWNER).is_ok() {
                return BOOL(1);
            }
            if GetWindowTextLengthW(hwnd) <= 0 {
                return BOOL(1);
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&mut cloaked as *mut u32).cast::<c_void>(),
                size_of::<u32>() as u32,
            )
            .is_ok()
                && cloaked != 0
            {
                return BOOL(1); // suspended UWP apps and other virtual-desktop ghosts
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0 {
                out.push(TopWindow { hwnd, pid });
            }
        }
        BOOL(1)
    }

    fn top_level_windows() -> Vec<TopWindow> {
        let mut out: Vec<TopWindow> = Vec::new();
        // SAFETY: the callback only touches the Vec behind `lparam`, which outlives the call.
        let r = unsafe {
            EnumWindows(
                Some(collect_window),
                LPARAM((&mut out as *mut Vec<TopWindow>) as isize),
            )
        };
        if let Err(e) = r {
            log::warn!("EnumWindows failed: {e}");
        }
        out
    }

    pub fn window_counts() -> Vec<(String, usize)> {
        let windows = top_level_windows();
        let mut by_exe: HashMap<String, usize> = HashMap::new();
        let mut names: HashMap<u32, Option<String>> = HashMap::new();
        for w in &windows {
            let name = names.entry(w.pid).or_insert_with(|| {
                proc::image_path(w.pid)
                    .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
            });
            *by_exe
                .entry(name.clone().unwrap_or_else(|| "(unreadable)".into()))
                .or_default() += 1;
        }
        let mut v: Vec<_> = by_exe.into_iter().collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        v
    }

    fn close_app(pid: u32) -> Result<(), SysError> {
        let targets: Vec<HWND> = top_level_windows()
            .into_iter()
            .filter(|w| w.pid == pid)
            .map(|w| w.hwnd)
            .collect();
        if targets.is_empty() {
            return Err(SysError::Failed(format!(
                "pid {pid} has no window to close"
            )));
        }
        let mut posted = 0;
        for hwnd in targets {
            // SAFETY: plain FFI call; a window that vanished just makes the post fail.
            match unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) } {
                Ok(()) => posted += 1,
                Err(e) => log::debug!("WM_CLOSE to pid {pid} failed: {e}"),
            }
        }
        if posted == 0 {
            return Err(SysError::Failed(format!("WM_CLOSE to pid {pid} failed")));
        }
        Ok(())
    }

    // ---- throttle and launch --------------------------------------------------------------

    fn throttle(pid: u32, on: bool) -> Result<(), SysError> {
        // SAFETY: plain FFI; the handle is owned by `OwnedHandle` right away.
        let handle = unsafe {
            OpenProcess(
                PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                pid,
            )
        }
        .map_err(|e| fail(&format!("open pid {pid}"), e))?;
        let handle = OwnedHandle(handle);

        let class = if on {
            BELOW_NORMAL_PRIORITY_CLASS
        } else {
            NORMAL_PRIORITY_CLASS
        };
        // SAFETY: `handle` is a live process handle with PROCESS_SET_INFORMATION.
        let priority = unsafe { SetPriorityClass(handle.0, class) };

        let mask = if on {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        };
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            // Control the speed bit; on: throttled, off: control released to the system.
            ControlMask: mask,
            StateMask: mask,
        };
        // SAFETY: `state` is a PROCESS_POWER_THROTTLING_STATE of the size passed.
        let eco = unsafe {
            SetProcessInformation(
                handle.0,
                ProcessPowerThrottling,
                (&state as *const PROCESS_POWER_THROTTLING_STATE).cast::<c_void>(),
                size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            )
        };
        match (priority, eco) {
            (Err(p), Err(e)) => Err(SysError::Failed(format!(
                "throttle pid {pid}: priority: {p}; EcoQoS: {e}"
            ))),
            (p, e) => {
                if let Err(p) = p {
                    log::warn!("priority of pid {pid} not changed: {p}");
                }
                if let Err(e) = e {
                    log::warn!("EcoQoS of pid {pid} not changed: {e}");
                }
                Ok(())
            }
        }
    }

    fn launch(exe: &Path) -> Result<(), SysError> {
        let cwd = exe.parent().map(Path::to_path_buf);
        crate::shell::launch(&Launch::Exe {
            path: exe.to_path_buf(),
            args: Vec::new(),
            cwd,
        })
        .map_err(|e| SysError::Failed(e.to_string()))
    }
}

#[cfg(not(windows))]
mod imp {
    use std::collections::HashMap;

    use respawn_core::gamemode::{SysAction, SysError, SysState};

    use super::DisplayDetail;

    pub fn state() -> Result<SysState, SysError> {
        Ok(SysState::default())
    }

    pub fn apply(_action: &SysAction, _names: &HashMap<String, String>) -> Result<(), SysError> {
        Err(SysError::Unsupported("Game Mode needs Windows".into()))
    }

    pub fn window_counts() -> Vec<(String, usize)> {
        Vec::new()
    }

    pub fn display_details() -> Vec<DisplayDetail> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_round_trips() {
        let g = 0x381b4222_f694_41f0_9685_ff5bb260df2e_u128;
        let s = guid_to_string(g);
        assert_eq!(s, "381b4222-f694-41f0-9685-ff5bb260df2e");
        assert_eq!(parse_guid(&s), Some(g));
        assert_eq!(
            parse_guid("{381B4222-F694-41F0-9685-FF5BB260DF2E}"),
            Some(g)
        );
        assert_eq!(parse_guid("381b4222-f694"), None);
        assert_eq!(parse_guid("zzzzzzzz-f694-41f0-9685-ff5bb260df2e"), None);
    }

    #[test]
    fn display_id_round_trips_including_negative_high_part() {
        let id = display_id(-1, 0xabcd, 4357);
        assert_eq!(id, "ffffffff:abcd:4357");
        assert_eq!(parse_display_id(&id), Some((-1, 0xabcd, 4357)));
        assert_eq!(parse_display_id("0:1:2:3"), None);
        assert_eq!(parse_display_id("x:1:2"), None);
    }

    #[test]
    fn hdr_bits() {
        assert_eq!(hdr_from_bits(0), (false, false));
        assert_eq!(hdr_from_bits(0b001), (true, false));
        assert_eq!(hdr_from_bits(0b011), (true, true));
        // wide colour enforced: no real HDR even if bit 0 is set
        assert_eq!(hdr_from_bits(0b101), (false, false));
        assert_eq!(hdr_from_bits(0b010), (false, false));
    }

    #[test]
    fn display_matching_falls_back_to_name_then_target() {
        let present = vec![
            ("0:aa:10".to_string(), "ASUS VG27AQ".to_string()),
            ("0:aa:11".to_string(), "Other".to_string()),
        ];
        // exact
        assert_eq!(match_display("0:aa:10", None, &present), Some("0:aa:10"));
        // LUID changed, name known
        assert_eq!(
            match_display("0:bb:99", Some("ASUS VG27AQ"), &present),
            Some("0:aa:10")
        );
        // LUID changed, name unknown, target id same
        assert_eq!(match_display("0:bb:11", None, &present), Some("0:aa:11"));
        // nothing
        assert_eq!(match_display("0:bb:12", Some("Nope"), &present), None);
        // ambiguous name
        let twins = vec![
            ("0:aa:1".to_string(), "Same".to_string()),
            ("0:aa:2".to_string(), "Same".to_string()),
        ];
        assert_eq!(match_display("0:bb:9", Some("Same"), &twins), None);
    }

    #[test]
    fn off_windows_backend_is_inert() {
        if cfg!(windows) {
            return;
        }
        let mut s = WinSystem::new();
        assert_eq!(s.state().unwrap(), SysState::default());
        assert!(s.apply(&SysAction::CloseApp { pid: 1 }).is_err());
    }
}
