//! One Respawn per user. The first instance owns a named mutex; a second one asks the first to
//! show its window (a message to the tray's message-only window) and the caller then exits.
//!
//! Call [`acquire`] before anything else in `main`, keep the guard alive for the whole run.

/// Outcome of [`acquire`].
pub enum Instance {
    /// This process is the first. Hold the guard until exit.
    First(InstanceGuard),
    /// Another instance was running and has been asked to open its window. Exit now.
    AlreadyRunning,
}

/// Owns the mutex; dropping it lets the next launch become the first instance.
pub struct InstanceGuard {
    #[cfg(windows)]
    handle: windows::Win32::Foundation::HANDLE,
}

// SAFETY: a mutex handle is just a kernel object reference; moving it between threads is fine.
#[cfg(windows)]
unsafe impl Send for InstanceGuard {}

#[cfg(windows)]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        // SAFETY: the handle came from `CreateMutexW` and is closed exactly once.
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

/// Takes the single-instance mutex. If it cannot be created at all the run continues as the
/// first instance (a failed guard must never stop the app from starting).
pub fn acquire() -> Instance {
    imp::acquire()
}

#[cfg(windows)]
mod imp {
    use std::time::Duration;

    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, HWND_MESSAGE, PostMessageW};
    use windows::core::{HSTRING, PCWSTR};

    use super::*;
    use crate::tray::{WINDOW_CLASS, WM_WAKE};

    const MUTEX_NAME: &str = r"Local\Respawn.SingleInstance";
    const WAKE_TRIES: u32 = 10;
    const WAKE_PAUSE: Duration = Duration::from_millis(200);

    /// Posts the wake message to the first instance's tray window. The first instance may still
    /// be starting up, so look for the window a few times.
    fn wake_first() -> bool {
        let class = HSTRING::from(WINDOW_CLASS);
        for _ in 0..WAKE_TRIES {
            // SAFETY: plain FFI calls with valid, NUL-terminated strings.
            let hwnd: HWND =
                unsafe { FindWindowExW(Some(HWND_MESSAGE), None, &class, PCWSTR::null()) }
                    .unwrap_or_default();
            if !hwnd.is_invalid()
                // SAFETY: `hwnd` was just returned by `FindWindowExW`.
                && unsafe { PostMessageW(Some(hwnd), WM_WAKE, Default::default(), Default::default()) }
                    .is_ok()
            {
                return true;
            }
            std::thread::sleep(WAKE_PAUSE);
        }
        false
    }

    pub fn acquire() -> Instance {
        let name = HSTRING::from(MUTEX_NAME);
        // SAFETY: plain FFI call; `name` outlives it.
        let handle = match unsafe { CreateMutexW(None, false, &name) } {
            Ok(h) => h,
            Err(e) => {
                log::warn!("single-instance mutex failed: {e}; continuing without it");
                return Instance::First(InstanceGuard {
                    handle: Default::default(),
                });
            }
        };
        // SAFETY: reads the thread's last error right after `CreateMutexW`.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // SAFETY: closing the handle we just opened.
            unsafe {
                let _ = CloseHandle(handle);
            }
            if !wake_first() {
                log::warn!("another Respawn is running but its window did not answer");
            }
            return Instance::AlreadyRunning;
        }
        Instance::First(InstanceGuard { handle })
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn acquire() -> Instance {
        Instance::First(InstanceGuard {})
    }
}
