//! Launching, DPI, console and time zone.

use std::path::Path;

use respawn_core::model::Launch;
use respawn_core::platform::PlatformError;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows::Win32::System::Time::{
    GetTimeZoneInformation, TIME_ZONE_ID_INVALID, TIME_ZONE_INFORMATION,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Documents, FOLDERID_LocalAppData, FOLDERID_LocalAppDataLow, FOLDERID_Profile,
    FOLDERID_ProgramData, FOLDERID_Public, FOLDERID_RoamingAppData, FOLDERID_Windows,
    KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

use crate::com::{Apartment, ComGuard};
use crate::platform::quote_arg;

/// Per-monitor DPI awareness. Already set (manifest, another call) is fine.
pub fn set_dpi_awareness() {
    // SAFETY: plain FFI call.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Lets a GUI-subsystem exe print to the console it was started from.
pub fn attach_parent_console() {
    // SAFETY: plain FFI call; failure (no parent console) is fine.
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

fn shell_open(file: &str, params: Option<&str>, cwd: Option<&Path>) -> Result<(), PlatformError> {
    // ShellExecute wants an STA thread for some handlers.
    let _com = ComGuard::init(Apartment::Single);
    let file_w = HSTRING::from(file);
    let params_w = params.map(HSTRING::from);
    let cwd_w = cwd.map(|p| HSTRING::from(p.as_os_str()));
    let pcwstr = |h: &Option<HSTRING>| h.as_ref().map_or(PCWSTR::null(), |h| PCWSTR(h.as_ptr()));
    // SAFETY: all strings outlive the call.
    let inst = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &file_w,
            pcwstr(&params_w),
            pcwstr(&cwd_w),
            SW_SHOWNORMAL,
        )
    };
    // Documented: a value above 32 is success, anything else an error code.
    let code = inst.0 as isize;
    if code <= 32 {
        return Err(PlatformError::Launch(format!(
            "ShellExecute({file}) failed with code {code}"
        )));
    }
    Ok(())
}

pub fn launch(launch: &Launch) -> Result<(), PlatformError> {
    match launch {
        Launch::Uri(u) => shell_open(u, None, None),
        Launch::Exe { path, args, cwd } => {
            let params = args
                .iter()
                .map(|a| quote_arg(a))
                .collect::<Vec<_>>()
                .join(" ");
            let params = (!params.is_empty()).then_some(params);
            shell_open(&path.to_string_lossy(), params.as_deref(), cwd.as_deref())
        }
    }
}

/// `TIME_ZONE_ID_DAYLIGHT` from the `GetTimeZoneInformation` documentation.
const TIME_ZONE_ID_DAYLIGHT: u32 = 2;

/// Seconds east of UTC right now, DST included; 0 when Windows does not say.
pub fn utc_offset_secs() -> i64 {
    let mut tz = TIME_ZONE_INFORMATION::default();
    // SAFETY: `tz` is a valid out parameter.
    let id = unsafe { GetTimeZoneInformation(&mut tz) };
    if id == TIME_ZONE_ID_INVALID {
        return 0;
    }
    let extra = if id == TIME_ZONE_ID_DAYLIGHT {
        tz.DaylightBias
    } else {
        tz.StandardBias
    };
    -(i64::from(tz.Bias) + i64::from(extra)) * 60
}

/// A Windows known folder (follows a moved Documents folder, OneDrive and so on).
fn known_folder(id: &windows::core::GUID) -> Option<std::path::PathBuf> {
    // SAFETY: `id` is a valid GUID; on success the returned string is owned by us and is
    // freed with `CoTaskMemFree` once copied.
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        s.filter(|s| !s.is_empty()).map(std::path::PathBuf::from)
    }
}

/// The folders save paths are made from, from the shell; anything it will not say comes from
/// the `dirs` crate. Steam is found through the registry.
pub fn saves_env() -> respawn_core::saves::SaveEnv {
    let mut env = respawn_core::saves::SaveEnv::from_system();
    let set = |slot: &mut Option<std::path::PathBuf>, id: &windows::core::GUID| {
        if let Some(p) = known_folder(id) {
            *slot = Some(p);
        }
    };
    set(&mut env.home, &FOLDERID_Profile);
    set(&mut env.win_app_data, &FOLDERID_RoamingAppData);
    set(&mut env.win_local_app_data, &FOLDERID_LocalAppData);
    set(&mut env.win_local_app_data_low, &FOLDERID_LocalAppDataLow);
    set(&mut env.win_documents, &FOLDERID_Documents);
    set(&mut env.win_public, &FOLDERID_Public);
    set(&mut env.win_program_data, &FOLDERID_ProgramData);
    set(&mut env.win_dir, &FOLDERID_Windows);
    env.steam_root = crate::locate::steam_root();
    env
}
