//! Cross-edge drag source detection: which files is the user
//! dragging right now? The OS drag data object lives in the source
//! app, so the one reliable cross-process signal at drag start is
//! the foreground file manager's current selection. On Windows that
//! is Explorer (or the desktop) via the Shell COM automation
//! interface (`ShellWindows` -> `Document.SelectedItems`), queried
//! once at button-down on a blocking thread — never on the input
//! hot path. Other platforms return empty for now: clipboard-file
//! copy/paste is the cross-platform path there.

use std::path::PathBuf;

/// Whether this platform can resolve a drag's source files.
#[must_use]
pub const fn drag_source_supported() -> bool {
    cfg!(target_os = "windows")
}

/// Files selected in the foreground file-manager window, if it is
/// one. Blocking (COM); call from a dedicated thread at drag start.
/// Empty when the foreground window is not a file manager, nothing
/// is selected, or the platform has no drag-source backend.
/// Cheap foreground check (window class only, no COM): true when
/// Explorer/desktop is foreground. Callers gate the blocking
/// selection snapshot on this so ordinary clicks in other apps
/// never spawn snapshot threads — that per-click thread+retry
/// churn was felt as improper/laggy clicks on the own system.
#[must_use]
pub fn foreground_is_file_manager() -> bool {
    #[cfg(target_os = "windows")]
    {
        windows::foreground_is_explorer().is_some()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

#[must_use]
pub fn foreground_drag_files() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        windows::foreground_explorer_selection()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

#[cfg(target_os = "windows")]
mod windows {
    use std::ffi::c_void;
    use std::path::PathBuf;

    use windows_sys::Win32::System::Com::{
        CLSCTX_LOCAL_SERVER, CoCreateInstance, CoInitializeEx, CoUninitialize, DISPPARAMS,
    };
    use windows_sys::Win32::System::Variant::{VARIANT, VariantClear};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow};
    use windows_sys::core::GUID;

    const CLSID_SHELL_WINDOWS: GUID = GUID::from_u128(0x9ba0_5972_f6a8_11cf_a442_00a0_c90a_8f39);
    const IID_IDISPATCH: GUID = GUID::from_u128(0x0002_0400_0000_0000_c000_0000_0000_0046);
    const IID_NULL: GUID = GUID::from_u128(0);
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const RPC_E_CHANGED_MODE: i32 = -2_147_417_850; // 0x80010106
    const DISPATCH_METHOD: u16 = 1;
    const DISPATCH_PROPERTYGET: u16 = 2;
    const VT_EMPTY: u16 = 0;
    const VT_I4: u16 = 3;
    const VT_BSTR: u16 = 8;
    const VT_DISPATCH: u16 = 9;
    const VT_UNKNOWN: u16 = 13;
    const VT_I8: u16 = 20;
    const VT_INT: u16 = 22;
    const MAX_SELECTED: i64 = 256;

    /// Minimal `IDispatch` vtable (COM ABI): IUnknown + the four
    /// IDispatch methods. Only `GetIDsOfNames` and `Invoke` are used.
    #[repr(C)]
    struct IDispatchVtbl {
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        get_type_info_count: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32,
        get_type_info: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32,
        get_ids_of_names: unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            *const *const u16,
            u32,
            u32,
            *mut i32,
        ) -> i32,
        invoke: unsafe extern "system" fn(
            *mut c_void,
            i32,
            *const GUID,
            u32,
            u16,
            *mut DISPPARAMS,
            *mut VARIANT,
            *mut c_void,
            *mut u32,
        ) -> i32,
    }

    #[repr(C)]
    struct IDispatch {
        vtbl: *const IDispatchVtbl,
    }

    /// Owning COM dispatch pointer; `Release` on drop.
    struct Dispatch(*mut IDispatch);

    impl Drop for Dispatch {
        fn drop(&mut self) {
            if !self.0.is_null() {
                #[allow(unsafe_code)]
                // SAFETY: pointer came from COM with a reference we
                // own; released exactly once here.
                unsafe {
                    ((*(*self.0).vtbl).release)(self.0.cast());
                }
            }
        }
    }

    /// Owning VARIANT; `VariantClear` on drop.
    struct Variant(VARIANT);

    impl Drop for Variant {
        fn drop(&mut self) {
            #[allow(unsafe_code)]
            // SAFETY: `self.0` is a valid VARIANT (zero-initialized
            // or filled by Invoke); VariantClear releases its
            // contents exactly once.
            unsafe {
                let _ = VariantClear(&mut self.0);
            }
        }
    }

    impl Variant {
        fn empty() -> Self {
            #[allow(unsafe_code)]
            // SAFETY: an all-zero VARIANT is VT_EMPTY.
            Self(unsafe { core::mem::zeroed() })
        }

        fn i32(value: i32) -> Self {
            let mut variant = Self::empty();
            variant.0.Anonymous.Anonymous.vt = VT_I4;
            variant.0.Anonymous.Anonymous.Anonymous.lVal = value;
            variant
        }

        fn vt(&self) -> u16 {
            #[allow(unsafe_code)]
            // SAFETY: vt is the always-valid discriminant field of
            // the VARIANT union.
            unsafe {
                self.0.Anonymous.Anonymous.vt
            }
        }

        fn as_i64(&self) -> Option<i64> {
            #[allow(unsafe_code)]
            // SAFETY: union arm selected by the vt check.
            unsafe {
                match self.vt() {
                    VT_I4 | VT_INT => Some(i64::from(self.0.Anonymous.Anonymous.Anonymous.lVal)),
                    VT_I8 => Some(self.0.Anonymous.Anonymous.Anonymous.llVal),
                    _ => None,
                }
            }
        }

        fn as_string(&self) -> Option<String> {
            if self.vt() != VT_BSTR {
                return None;
            }
            #[allow(unsafe_code)]
            // SAFETY: vt is VT_BSTR, so bstrVal is a valid BSTR (or
            // null); its length prefix sits 4 bytes before the data.
            unsafe {
                let bstr = self.0.Anonymous.Anonymous.Anonymous.bstrVal;
                if bstr.is_null() {
                    return None;
                }
                let byte_len = *(bstr.cast::<u8>().sub(4).cast::<u32>()) as usize;
                let units = core::slice::from_raw_parts(bstr, byte_len / 2);
                Some(String::from_utf16_lossy(units))
            }
        }

        /// Takes the dispatch pointer out (leaving VT_EMPTY behind
        /// so the drop-time VariantClear does not double-release).
        fn take_dispatch(&mut self) -> Option<Dispatch> {
            #[allow(unsafe_code)]
            // SAFETY: union arm selected by the vt check; ownership
            // of the reference transfers to the returned Dispatch.
            unsafe {
                let ptr = match self.vt() {
                    VT_DISPATCH => self.0.Anonymous.Anonymous.Anonymous.pdispVal,
                    VT_UNKNOWN => {
                        let unknown = self.0.Anonymous.Anonymous.Anonymous.punkVal;
                        if unknown.is_null() {
                            return None;
                        }
                        let mut dispatch: *mut c_void = core::ptr::null_mut();
                        let vtbl = *(unknown.cast::<*const IDispatchVtbl>());
                        let hr = ((*vtbl).query_interface)(unknown, &IID_IDISPATCH, &mut dispatch);
                        if hr < 0 || dispatch.is_null() {
                            return None;
                        }
                        dispatch
                    }
                    _ => return None,
                };
                if ptr.is_null() {
                    return None;
                }
                self.0.Anonymous.Anonymous.vt = VT_EMPTY;
                Some(Dispatch(ptr.cast()))
            }
        }
    }

    impl Dispatch {
        fn invoke(&self, name: &str, flags: u16, args: &mut [Variant]) -> Option<Variant> {
            let wide: Vec<u16> = name.encode_utf16().chain(core::iter::once(0)).collect();
            let names = [wide.as_ptr()];
            let mut dispid: i32 = 0;
            #[allow(unsafe_code)]
            // SAFETY: self.0 is a live IDispatch; `names` points at
            // a null-terminated UTF-16 string valid for the call.
            let hr = unsafe {
                ((*(*self.0).vtbl).get_ids_of_names)(
                    self.0.cast(),
                    &IID_NULL,
                    names.as_ptr(),
                    1,
                    0x0400, // LOCALE_USER_DEFAULT
                    &mut dispid,
                )
            };
            if hr < 0 {
                return None;
            }
            // DISPPARAMS args are in reverse order.
            args.reverse();
            let mut raw_args: Vec<VARIANT> = args.iter().map(|arg| arg.0).collect();
            let mut params = DISPPARAMS {
                rgvarg: if raw_args.is_empty() {
                    core::ptr::null_mut()
                } else {
                    raw_args.as_mut_ptr()
                },
                rgdispidNamedArgs: core::ptr::null_mut(),
                cArgs: raw_args.len() as u32,
                cNamedArgs: 0,
            };
            let mut result = Variant::empty();
            #[allow(unsafe_code)]
            // SAFETY: params/result are valid for the call; the
            // callee does not retain arg pointers. Result ownership
            // transfers to the returned Variant.
            let hr = unsafe {
                ((*(*self.0).vtbl).invoke)(
                    self.0.cast(),
                    dispid,
                    &IID_NULL,
                    0x0400,
                    flags,
                    &mut params,
                    &mut result.0,
                    core::ptr::null_mut(),
                    core::ptr::null_mut(),
                )
            };
            if hr < 0 {
                return None;
            }
            Some(result)
        }

        fn prop_i64(&self, name: &str) -> Option<i64> {
            self.invoke(name, DISPATCH_PROPERTYGET, &mut [])?.as_i64()
        }

        fn prop_dispatch(&self, name: &str) -> Option<Dispatch> {
            self.invoke(name, DISPATCH_PROPERTYGET, &mut [])?
                .take_dispatch()
        }

        fn item(&self, index: i32) -> Option<Dispatch> {
            self.invoke("Item", DISPATCH_METHOD, &mut [Variant::i32(index)])?
                .take_dispatch()
        }
    }

    pub(super) fn foreground_is_explorer() -> Option<isize> {
        #[allow(unsafe_code)]
        // SAFETY: plain window queries; class-name buffer is sized
        // and null-terminated by GetClassNameW within its length.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return None;
            }
            let mut class = [0u16; 64];
            let len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
            if len <= 0 {
                return None;
            }
            let class = String::from_utf16_lossy(&class[..len as usize]);
            matches!(
                class.as_str(),
                "CabinetWClass" | "ExploreWClass" | "Progman" | "WorkerW"
            )
            .then_some(hwnd as isize)
        }
    }

    pub(super) fn foreground_explorer_selection() -> Vec<PathBuf> {
        let Some(foreground_hwnd) = foreground_is_explorer() else {
            return Vec::new();
        };
        #[allow(unsafe_code)]
        // SAFETY: COM init on this blocking thread; balanced by
        // CoUninitialize below unless the apartment was already
        // initialized differently (RPC_E_CHANGED_MODE), in which
        // case we must not uninitialize.
        let hr = unsafe { CoInitializeEx(core::ptr::null(), COINIT_APARTMENTTHREADED) };
        let must_uninit = hr >= 0;
        if hr < 0 && hr != RPC_E_CHANGED_MODE {
            return Vec::new();
        }
        let files = shell_windows_selection(foreground_hwnd);
        if must_uninit {
            #[allow(unsafe_code)]
            // SAFETY: balances the successful CoInitializeEx above,
            // after every COM pointer has been dropped.
            unsafe {
                CoUninitialize();
            }
        }
        files
    }

    fn shell_windows_selection(foreground_hwnd: isize) -> Vec<PathBuf> {
        let mut raw: *mut c_void = core::ptr::null_mut();
        #[allow(unsafe_code)]
        // SAFETY: CLSID/IID are valid GUIDs; on success `raw` holds
        // an IDispatch reference we own.
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_SHELL_WINDOWS,
                core::ptr::null_mut(),
                CLSCTX_LOCAL_SERVER,
                &IID_IDISPATCH,
                &mut raw,
            )
        };
        if hr < 0 || raw.is_null() {
            return Vec::new();
        }
        let shell = Dispatch(raw.cast());
        let Some(count) = shell.prop_i64("Count") else {
            return Vec::new();
        };
        for index in 0..count.min(64) {
            let Some(window) = shell.item(index as i32) else {
                continue;
            };
            if window.prop_i64("HWND") != Some(foreground_hwnd as i64) {
                continue;
            }
            let Some(document) = window.prop_dispatch("Document") else {
                continue;
            };
            let Some(selected) = document.prop_dispatch("SelectedItems") else {
                continue;
            };
            let Some(selected_count) = selected.prop_i64("Count") else {
                continue;
            };
            let mut files = Vec::new();
            for item_index in 0..selected_count.min(MAX_SELECTED) {
                let Some(item) = selected.item(item_index as i32) else {
                    continue;
                };
                if let Some(path) = item
                    .invoke("Path", DISPATCH_PROPERTYGET, &mut [])
                    .and_then(|variant| variant.as_string())
                    && !path.is_empty()
                {
                    files.push(PathBuf::from(path));
                }
            }
            return files;
        }
        Vec::new()
    }
}
