//! Runtime detection of Wine / Proton (`ntdll.dll!wine_get_version`).
//!
//! Used across the loader, HLE, and GPU backend to adapt Windows-only
//! workarounds (such as WDDM async residency, `SEC_RESERVE` page-by-page
//! commits, and Windows-only D3D12 interfaces) when running under Proton on
//! Linux.

/// The Wine version string reported by `ntdll.dll!wine_get_version`, or `None`
/// on native Windows (and on non-Windows targets).
#[cfg(windows)]
pub fn version() -> Option<&'static str> {
    use std::ffi::{CStr, c_char, c_void};
    use std::sync::OnceLock;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleA(module: *const c_char) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, proc: *const c_char) -> *const c_void;
    }

    static VERSION: OnceLock<Option<&'static str>> = OnceLock::new();
    *VERSION.get_or_init(|| {
        // SAFETY: `ntdll.dll` is always loaded in a Windows/Wine process, and
        // `wine_get_version` returns a static NUL-terminated ASCII string.
        unsafe {
            let ntdll = GetModuleHandleA(c"ntdll.dll".as_ptr());
            if ntdll.is_null() {
                return None;
            }
            let proc = GetProcAddress(ntdll, c"wine_get_version".as_ptr());
            if proc.is_null() {
                return None;
            }
            let get_version: unsafe extern "C" fn() -> *const c_char = std::mem::transmute(proc);
            let ptr = get_version();
            (!ptr.is_null())
                .then(|| CStr::from_ptr(ptr).to_str().ok())
                .flatten()
        }
    })
}

/// Always `None` on non-Windows hosts.
#[cfg(not(windows))]
pub fn version() -> Option<&'static str> {
    None
}

/// Whether this process is running under Wine / Proton.
pub fn on_wine() -> bool {
    version().is_some()
}

/// One-line summary of the Wine / Proton environment for startup logs, or
/// `None` on native Windows.
pub fn summary() -> Option<String> {
    let ver = version()?;
    let mut parts = vec![format!("Wine {ver}")];
    for key in [
        "SteamAppId",
        "PROTON_LOG",
        "VKD3D_CONFIG",
        "VKD3D_SHADER_MODEL",
        "VKD3D_FEATURE_LEVEL",
    ] {
        if let Ok(val) = std::env::var(key)
            && !val.is_empty()
        {
            parts.push(format!("{key}={val}"));
        }
    }
    Some(parts.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_wine_matches_version() {
        assert_eq!(on_wine(), version().is_some());
        assert_eq!(on_wine(), summary().is_some());
    }
}
