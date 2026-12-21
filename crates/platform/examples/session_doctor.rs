//! Cross-OS session doctor printing detected display server, permissions, and capabilities.

fn main() {
    let report = driftpad_platform::probe_current_session();
    println!("os={} session={:?}", report.os, report.session);
    println!("compositor={}", report.compositor_detail);
    println!(
        "capabilities: capture={} inject={} clipboard={} native_drag={}",
        report.can_capture_input,
        report.can_inject_input,
        report.can_sync_clipboard,
        report.can_native_drag
    );
    if !report.required_permissions.is_empty() {
        println!("required_permissions:");
        for perm in &report.required_permissions {
            println!("  - {perm}");
        }
    }
    for note in &report.notes {
        println!("note: {note}");
    }
}
