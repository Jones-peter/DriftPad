//! Optional Windows Service + interactive session-helper privilege probing (with cross-OS fallback).

use serde::{Deserialize, Serialize};

/// Structured privilege, session, and service-host report for UAC / lock-screen diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServicePrivilegeReport {
    /// Target operating system name.
    pub os: String,
    /// Whether the current process holds elevated / administrator privileges.
    pub is_elevated: bool,
    /// OS session ID of this process (`0` = Windows Session 0 service context).
    pub current_session_id: u32,
    /// Active interactive console session ID (`0xFFFF_FFFF` if headless).
    pub active_console_session_id: u32,
    /// Whether running inside Windows Session 0 service context.
    pub running_as_service_session0: bool,
    /// Whether UAC prompts, lock screen, and elevated windows can receive input.
    pub can_access_uac_and_lock_screen: bool,
    /// Registered service identifier (`DriftpadService`).
    pub service_name: String,
    /// Documented, opt-in command hint for installing the background service (never auto-executed).
    pub install_hint: String,
}

/// Probes current OS privilege level, interactive session ID, and service-host status.
#[must_use]
pub fn probe_service_privilege() -> ServicePrivilegeReport {
    #[cfg(target_os = "windows")]
    {
        windows_impl::probe_windows_service_privilege()
    }
    #[cfg(target_os = "macos")]
    {
        ServicePrivilegeReport {
            os: "macos".to_owned(),
            is_elevated: false,
            current_session_id: 1,
            active_console_session_id: 1,
            running_as_service_session0: false,
            can_access_uac_and_lock_screen: false,
            service_name: "io.driftpad.daemon".to_owned(),
            install_hint:
                "launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/io.driftpad.daemon.plist"
                    .to_owned(),
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        ServicePrivilegeReport {
            os: std::env::consts::OS.to_owned(),
            is_elevated: false,
            current_session_id: 1,
            active_console_session_id: 1,
            running_as_service_session0: false,
            can_access_uac_and_lock_screen: false,
            service_name: "driftpadd.service".to_owned(),
            install_hint: "systemctl --user enable --now driftpadd.service".to_owned(),
        }
    }
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use std::mem::size_of;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows_sys::Win32::System::RemoteDesktop::{
        ProcessIdToSessionId, WTSGetActiveConsoleSessionId,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, OpenProcessToken,
    };

    use super::ServicePrivilegeReport;

    pub(super) fn probe_windows_service_privilege() -> ServicePrivilegeReport {
        #[allow(unsafe_code)]
        // SAFETY: `GetCurrentProcessId` and `WTSGetActiveConsoleSessionId` take no pointers and are always safe.
        let (pid, active_console_session_id) =
            unsafe { (GetCurrentProcessId(), WTSGetActiveConsoleSessionId()) };

        let mut current_session_id = 0u32;
        #[allow(unsafe_code)]
        // SAFETY: `current_session_id` is a valid writable `u32` out-parameter.
        let _ = unsafe { ProcessIdToSessionId(pid, &mut current_session_id) };

        let mut is_elevated = false;
        let mut token: HANDLE = null_mut();
        #[allow(unsafe_code)]
        // SAFETY: `GetCurrentProcess()` returns a valid pseudo-handle and `&mut token` is valid output storage.
        let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
        if opened != 0 && !token.is_null() {
            let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
            let mut returned_len = 0u32;
            #[allow(unsafe_code)]
            // SAFETY: `token` is an open process token handle with `TOKEN_QUERY`, and `elevation`
            // has exact size `size_of::<TOKEN_ELEVATION>()`.
            let ok = unsafe {
                GetTokenInformation(
                    token,
                    TokenElevation,
                    (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                    size_of::<TOKEN_ELEVATION>() as u32,
                    &mut returned_len,
                )
            };
            if ok != 0 {
                is_elevated = elevation.TokenIsElevated != 0;
            }
            #[allow(unsafe_code)]
            // SAFETY: `token` was opened by `OpenProcessToken` above and is closed once.
            unsafe {
                let _ = CloseHandle(token);
            }
        }

        let running_as_service_session0 = current_session_id == 0;
        ServicePrivilegeReport {
            os: "windows".to_owned(),
            is_elevated,
            current_session_id,
            active_console_session_id,
            running_as_service_session0,
            can_access_uac_and_lock_screen: running_as_service_session0,
            service_name: "DriftpadService".to_owned(),
            install_hint: r#"sc.exe create DriftpadService binPath= "\"C:\Program Files\Driftpad\driftpadd.exe\" --service" start= auto"#.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::probe_service_privilege;

    #[test]
    fn service_privilege_probe_returns_populated_report() {
        let report = probe_service_privilege();
        assert!(!report.os.is_empty());
        assert!(!report.service_name.is_empty());
        assert!(!report.install_hint.is_empty());
    }
}
