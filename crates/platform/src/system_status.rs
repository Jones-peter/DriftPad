//! Local battery + volume reporter for the system-status card
//! and peer sharing. Honest by construction: anything that
//! cannot be read reliably on this platform stays `None`
//! (desktop with no battery, macOS volume, …) and the UI shows
//! "unavailable" rather than a guessed number.

use driftpad_protocol::SystemStatus;

/// This machine's battery/volume right now. Cheap enough for a
/// 30 s cadence; never call it on an input hot path.
#[must_use]
pub fn local_system_status() -> SystemStatus {
    #[cfg(target_os = "windows")]
    {
        windows_status()
    }
    #[cfg(target_os = "linux")]
    {
        linux_status()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        SystemStatus::default()
    }
}

#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
fn windows_status() -> SystemStatus {
    use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
    use windows::Win32::Media::Audio::{
        IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SystemStatus::default();
    // Battery: SYSTEM_POWER_STATUS. BatteryLifePercent 255 =
    // unknown/no battery; ACLineStatus 1 = on AC power.
    // SAFETY: SYSTEM_POWER_STATUS is plain-old-data; zeroed is valid.
    let mut power: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    // SAFETY: GetSystemPowerStatus fills the struct we own.
    if unsafe { GetSystemPowerStatus(&mut power) } != 0 && power.BatteryLifePercent <= 100 {
        status.battery_percent = Some(power.BatteryLifePercent);
        status.charging = match power.ACLineStatus {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        };
    }
    // Volume: default render endpoint's master volume + mute via
    // Core Audio. COM is initialized per call on this thread and
    // always uninitialized, so no apartment leaks into callers.
    // SAFETY: standard COM activation sequence; every interface
    // is released by its RAII wrapper before CoUninitialize.
    unsafe {
        let init = CoInitializeEx(None, COINIT_MULTITHREADED);
        let volume = (|| -> Option<(u8, bool)> {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .ok()?;
            let endpoint: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None).ok()?;
            let scalar = endpoint.GetMasterVolumeLevelScalar().ok()?;
            let muted = endpoint.GetMute().ok()?.as_bool();
            let percent = (scalar.clamp(0.0, 1.0) * 100.0).round();
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            Some((percent as u8, muted))
        })();
        if let Some((percent, muted)) = volume {
            status.volume_percent = Some(percent);
            status.muted = Some(muted);
        }
        if init.is_ok() {
            CoUninitialize();
        }
    }
    status
}

#[cfg(target_os = "linux")]
fn linux_status() -> SystemStatus {
    // Battery from sysfs (first BAT* supply). Volume has no
    // reliable dependency-free source (PulseAudio/PipeWire/ALSA
    // differ), so it stays None — honest "unavailable".
    let mut status = SystemStatus::default();
    let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") else {
        return status;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("BAT") {
            continue;
        }
        let dir = entry.path();
        if let Ok(capacity) = std::fs::read_to_string(dir.join("capacity"))
            && let Ok(percent) = capacity.trim().parse::<u8>()
            && percent <= 100
        {
            status.battery_percent = Some(percent);
        }
        if let Ok(state) = std::fs::read_to_string(dir.join("status")) {
            status.charging = match state.trim() {
                "Charging" | "Full" => Some(true),
                "Discharging" | "Not charging" => Some(false),
                _ => None,
            };
        }
        break;
    }
    status
}

/// Sends a local media key (play_pause/next/prev/volume_up/
/// volume_down/mute). Windows only; other platforms error
/// honestly instead of pretending playback changed.
///
/// # Errors
/// Unknown action, unsupported platform, or injection failure.
pub fn media_control(action: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
        };
        let vk: u16 = match action {
            "play_pause" => 0xB3,
            "next" => 0xB0,
            "prev" => 0xB1,
            "volume_up" => 0xAF,
            "volume_down" => 0xAE,
            "mute" => 0xAD,
            _ => return Err(format!("unknown media action {action}")),
        };
        for flags in [0u32, KEYEVENTF_KEYUP] {
            let input = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: 0,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            #[allow(unsafe_code)]
            // SAFETY: one fully-initialised INPUT; SendInput reads it.
            let sent = unsafe {
                SendInput(
                    1,
                    &raw const input,
                    i32::try_from(std::mem::size_of::<INPUT>()).unwrap_or(40),
                )
            };
            if sent != 1 {
                return Err("media key injection failed".to_owned());
            }
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = action;
        Err("media control is Windows-only in this version".to_owned())
    }
}
