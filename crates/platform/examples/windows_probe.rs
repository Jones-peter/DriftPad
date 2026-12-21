//! Read-only hardware probe verifying Per-Monitor DPI v2 monitor enumeration on Windows.

use std::process::ExitCode;

fn main() -> ExitCode {
    match driftpad_platform::native_monitor_backend() {
        Ok(backend) => match backend.monitors() {
            Ok(monitors) => {
                println!("Detected {} monitor(s):", monitors.len());
                for m in monitors {
                    println!(
                        "  monitor #{}: {}x{} @ ({}, {}) scale {}%",
                        m.id.0, m.phys_width, m.phys_height, m.phys_x, m.phys_y, m.scale_percent
                    );
                }
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("monitor probe failed: {err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("platform backend unavailable: {err}");
            ExitCode::FAILURE
        }
    }
}
