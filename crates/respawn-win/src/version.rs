//! `FileDescription` from an exe's version resource.

use std::ffi::c_void;
use std::path::Path;

use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::core::{HSTRING, PCWSTR};

/// Fallback when the file has no `Translation` table: English (US), Unicode.
const FALLBACK_LANG_CP: u32 = 0x0409_04B0;

pub fn file_description(path: &Path) -> Option<String> {
    let file = HSTRING::from(path.as_os_str());
    // SAFETY: `file` is a valid NUL-terminated wide string.
    let size = unsafe { GetFileVersionInfoSizeW(&file, None) };
    if size == 0 {
        return None;
    }
    // u32 elements keep the block DWORD-aligned, as the version resource layout expects.
    let mut block = vec![0u32; (size as usize).div_ceil(4)];
    // SAFETY: `block` holds at least `size` bytes.
    unsafe {
        GetFileVersionInfoW(&file, None, size, block.as_mut_ptr().cast::<c_void>()).ok()?;
    }
    let base = block.as_ptr().cast::<c_void>();

    let mut candidates = Vec::new();
    if let Some((ptr, len)) = query(base, "\\VarFileInfo\\Translation")
        && len >= 4
    {
        // SAFETY: VerQueryValueW returned `len` readable bytes at `ptr` inside `block`; the
        // read is unaligned-safe.
        let pair = unsafe { ptr.cast::<u32>().read_unaligned() };
        // Two little-endian WORDs: language, then code page.
        candidates.push(((pair & 0xFFFF) << 16) | (pair >> 16));
    }
    candidates.push(FALLBACK_LANG_CP);

    for lang_cp in candidates {
        let sub = format!("\\StringFileInfo\\{lang_cp:08X}\\FileDescription");
        let Some((ptr, chars)) = query(base, &sub) else {
            continue;
        };
        // SAFETY: `chars` UTF-16 units are readable at `ptr` inside `block`.
        let units: Vec<u16> = (0..chars)
            .map(|i| unsafe { ptr.cast::<u16>().add(i).read_unaligned() })
            .collect();
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        let text = String::from_utf16_lossy(&units[..end]);
        let text = text.trim();
        if !text.is_empty() {
            return Some(text.to_string());
        }
    }
    None
}

/// `(pointer, length)` of the sub-block, `None` when it does not exist. Length is bytes for the
/// Translation table and characters for string values (VerQueryValueW's own unit).
fn query(block: *const c_void, sub: &str) -> Option<(*const c_void, usize)> {
    let sub = HSTRING::from(sub);
    let mut ptr: *mut c_void = std::ptr::null_mut();
    let mut len = 0u32;
    // SAFETY: `block` is a version block that outlives the call; out parameters are valid.
    let ok = unsafe { VerQueryValueW(block, PCWSTR(sub.as_ptr()), &mut ptr, &mut len) };
    if !ok.as_bool() || ptr.is_null() {
        return None;
    }
    Some((ptr.cast_const(), len as usize))
}
