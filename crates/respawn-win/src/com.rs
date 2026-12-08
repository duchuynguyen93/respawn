//! COM initialisation tied to a scope. COM is per thread, so every entry point that needs it
//! creates a guard on the calling thread and drops all interface pointers before the guard.

use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, COINIT_MULTITHREADED, CoInitializeEx,
    CoUninitialize,
};

#[derive(Clone, Copy)]
pub enum Apartment {
    Multi,
    Single,
}

pub struct ComGuard {
    uninit: bool,
}

impl ComGuard {
    /// Initialises COM for this thread. A thread already initialised the other way (the app's UI
    /// thread, say) keeps its mode and COM is still usable; that case is not an error.
    pub fn init(apartment: Apartment) -> ComGuard {
        let flags = match apartment {
            Apartment::Multi => COINIT_MULTITHREADED,
            Apartment::Single => COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
        };
        // SAFETY: plain FFI call, balanced by `CoUninitialize` in `Drop` when it succeeded.
        let hr = unsafe { CoInitializeEx(None, flags) };
        if hr == RPC_E_CHANGED_MODE {
            return ComGuard { uninit: false };
        }
        if hr.is_err() {
            log::warn!("CoInitializeEx failed: 0x{:08X}", hr.0 as u32);
            return ComGuard { uninit: false };
        }
        ComGuard { uninit: true }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninit {
            // SAFETY: pairs with the successful `CoInitializeEx` in `init`.
            unsafe { CoUninitialize() };
        }
    }
}
