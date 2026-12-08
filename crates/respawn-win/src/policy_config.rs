//! `IPolicyConfig`, the undocumented interface the Sound control panel uses to change the
//! default audio device. Declared here with windows-core's `interface` macro because the
//! `com-policy-config` crate pins an older `windows` version.
//!
//! Interface layout (GUIDs and method order) taken from `com-policy-config` 0.6.0,
//! https://crates.io/crates/com-policy-config, MIT License, Copyright (c) 2020 sidit77.
//! Only the vtable shape is reused; parameter types that this crate never calls are
//! declared as raw pointers.

#![allow(non_snake_case, clippy::too_many_arguments)]

use std::ffi::c_void;

use windows::Win32::Media::Audio::ERole;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, PCWSTR};

/// `PolicyConfigClient` coclass.
const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

#[windows_core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
pub unsafe trait IPolicyConfig: IUnknown {
    pub unsafe fn GetMixFormat(&self, device: PCWSTR, format: *mut *mut c_void) -> HRESULT;
    pub unsafe fn GetDeviceFormat(
        &self,
        device: PCWSTR,
        default: i32,
        format: *mut *mut c_void,
    ) -> HRESULT;
    pub unsafe fn ResetDeviceFormat(&self, device: PCWSTR) -> HRESULT;
    pub unsafe fn SetDeviceFormat(
        &self,
        device: PCWSTR,
        endpoint_format: *mut c_void,
        mix_format: *mut c_void,
    ) -> HRESULT;
    pub unsafe fn GetProcessingPeriod(
        &self,
        device: PCWSTR,
        default: i32,
        default_period: *mut i64,
        min_period: *mut i64,
    ) -> HRESULT;
    pub unsafe fn SetProcessingPeriod(&self, device: PCWSTR, period: *mut i64) -> HRESULT;
    pub unsafe fn GetShareMode(&self, device: PCWSTR, mode: *mut c_void) -> HRESULT;
    pub unsafe fn SetShareMode(&self, device: PCWSTR, mode: *mut c_void) -> HRESULT;
    pub unsafe fn GetPropertyValue(
        &self,
        device: PCWSTR,
        fx_store: i32,
        key: *const c_void,
        value: *mut c_void,
    ) -> HRESULT;
    pub unsafe fn SetPropertyValue(
        &self,
        device: PCWSTR,
        fx_store: i32,
        key: *const c_void,
        value: *mut c_void,
    ) -> HRESULT;
    pub unsafe fn SetDefaultEndpoint(&self, device: PCWSTR, role: ERole) -> HRESULT;
    pub unsafe fn SetEndpointVisibility(&self, device: PCWSTR, visible: i32) -> HRESULT;
}

/// A live `IPolicyConfig`. Lives and dies inside one audio call on one thread.
pub struct PolicyConfig(IPolicyConfig);

impl PolicyConfig {
    /// COM must be initialised on the calling thread.
    pub fn new() -> windows::core::Result<PolicyConfig> {
        // SAFETY: COM is initialised by the caller's guard.
        unsafe { CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) }.map(PolicyConfig)
    }

    /// Makes `device_id` the default endpoint for `role`.
    pub fn set_default_endpoint(
        &self,
        device_id: PCWSTR,
        role: ERole,
    ) -> windows::core::Result<()> {
        // SAFETY: `device_id` is a NUL-terminated string that outlives the call.
        unsafe { self.0.SetDefaultEndpoint(device_id, role) }.ok()
    }
}
